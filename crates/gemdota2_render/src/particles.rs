//! GPU rendering of birth-ordered particle-lane records. The caller owns
//! emission, authored forces and CP history. Only approved rows reach the GPU.
use crate::{
    Blend, Epoch, Error, GameTime, PageId, ParticleRow, PointLightDraw, Renderer,
    device::{Limits, RenderDevice},
    gpu::*,
    pipeline, texture,
};
pub use gemdota2_draw::{
    SheetPlayback, SheetRate, SpriteClock, SpriteDraw, SpriteLook, SpriteOrientation, SpriteShape,
    TextureMix,
};
pub use gemdota2_particles::{
    ControlPoints as ParticleControlPoints, Cue as ParticleCue, EffectId as ParticleEffectId,
    GameTime as ParticleGameTime, Start as ParticleStart, StatusLook,
    bridge::{AssetId as ParticleAssetId, SystemDefinition as ParticleSystemDefinition},
    gpu::Particle,
};
use gemdota2_particles::{
    EffectId, ModelParts, Playing, Primitive, Sample, Variables, Vec3,
    gpu::compute::{Evaluator, Launch},
};
use std::{collections::BTreeMap, sync::Arc};
use wgpu::BufferUsages as U;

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
    assert!(LAST_TEXTURE_CHANNELS == gemdota2_draw::LAST_TEXTURE_CHANNELS as u32);
    assert!(LAST_LAYER_BLEND == gemdota2_draw::LAST_LAYER_BLEND as u32);
    assert!(size_of::<GpuSpriteStyle>() <= SpritePool::STYLE_STRIDE);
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

/// How one renderer of an effect's tree draws, with its pages resolved.
#[derive(Clone, Copy, Debug)]
pub struct LiveSystemSprite {
    /// The system's place in the tree's preorder.
    pub system: u32,
    /// The renderer's place in its system's declaration.
    pub renderer: u32,
    /// The count, the clock and the point its visibility is measured at are the engine's to fill
    /// in.
    pub draw: SpriteDraw,
}

/// Host description of one active live GPU particle effect synchronized each frame.
pub struct LiveEffectInput<'a> {
    pub start: ParticleStart,
    pub definition: Arc<ParticleSystemDefinition>,
    /// Its points at `start`, when they have moved since.
    pub launch: Option<&'a ParticleControlPoints>,
    pub points: &'a ParticleControlPoints,
    /// In order of system, then renderer.
    pub sprites: &'a [LiveSystemSprite],
    /// It was told to end. One the evaluator knows nothing of, as after the device was lost, is then
    /// over: it would begin again and never be told.
    pub is_let_go: bool,
}

/// Identifies one particle of one effect over its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ParticleKey {
    pub effect: ParticleEffectId,
    pub system: u32,
    pub renderer: u32,
    pub birth: u64,
}

/// A model a particle draws at the dispatched instant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveModel {
    pub key: ParticleKey,
    /// The model's slot in its tree's asset table.
    pub asset: ParticleAssetId,
    /// The slot of the material that covers all of it.
    pub material: Option<ParticleAssetId>,
    pub skin: u32,
    pub parts: ModelParts<u32>,
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: f32,
    /// Linear colour and opacity.
    pub tint: [f32; 4],
    /// It is under what effects lay on the ground.
    pub is_laid: bool,
    /// The particle that draws it is not wholly there.
    pub is_faint: bool,
    /// The particle system writes per-particle alpha or alternate alpha.
    pub uses_alpha: bool,
    /// Places the model's mesh bounds center at the particle position (`m_bCenterOffset`).
    pub center_offset: bool,
    /// None for a model that stands still.
    pub playing: Option<Playing>,
    /// What it tells its material.
    pub variables: Variables,
}

/// One particle contributing to a `C_OP_RenderBlobs` metaball isosurface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlobPoint {
    pub position: [f32; 3],
    pub radius: f32,
    pub color: [f32; 3],
    pub alpha: f32,
}

/// A live `C_OP_RenderBlobs` metaball batch collected at the dispatched instant.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveBlob {
    pub effect: ParticleEffectId,
    pub system: u32,
    pub renderer: u32,
    /// Material slot in its tree's asset table.
    pub material: ParticleAssetId,
    pub cube_width: f32,
    pub cutoff_radius: f32,
    pub render_radius: f32,
    pub points: Vec<BlobPoint>,
}

/// What the particle of a status effect paints its bearer with at the dispatched instant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LivePaint {
    pub key: ParticleKey,
    pub look: StatusLook,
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
    models: Vec<LiveModel>,
    blobs: Vec<LiveBlob>,
    lights: Vec<PointLightDraw>,
    paints: Vec<LivePaint>,
}

impl LiveParticleEngine {
    /// What the last dispatch's particles are drawn as, in drawing order.
    #[must_use]
    pub fn sprites(&self) -> &[LiveSprite] {
        &self.sprites
    }

    /// The models the last dispatch's particles draw, in key order.
    #[must_use]
    pub fn models(&self) -> &[LiveModel] {
        &self.models
    }

    /// The metaball blob batches the last dispatch's particles draw.
    #[must_use]
    pub fn blobs(&self) -> &[LiveBlob] {
        &self.blobs
    }

    /// What the last dispatch's status effects paint with.
    #[must_use]
    pub fn paints(&self) -> &[LivePaint] {
        &self.paints
    }

    /// The lights the last dispatch's particles cast.
    #[must_use]
    pub fn lights(&self) -> &[PointLightDraw] {
        &self.lights
    }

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
        self.clear_draws();
    }

    fn clear_draws(&mut self) {
        self.sprites.clear();
        self.models.clear();
        self.blobs.clear();
        self.lights.clear();
        self.paints.clear();
    }

    /// Synchronize active effects, dispatch GPU particle evaluation at `time` within `max_bytes`,
    /// and collect drawable `LiveSprite` spans for `Renderer::draw_evaluated`.
    pub fn dispatch(
        &mut self,
        rd: &RenderDevice,
        time: GameTime,
        effects: &[LiveEffectInput<'_>],
        cues: &[ParticleCue],
        max_bytes: u64,
    ) -> Result<LiveDispatchOutcome, Error> {
        self.clear_draws();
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

        // 2. What ended while nothing was drawn has been fading since then.
        let mut since = i64::MIN;
        for moment in moments(cues, self.last_time, now) {
            let interval = [since, moment];
            if !advance(eval, effects, cues, interval, max_bytes, &mut outcome) {
                self.last_time = None;
                return Ok(outcome);
            }
            since = moment + 1;
        }
        self.last_time = Some(now);

        for run in eval.runs() {
            let span = eval.spans()[run.span];
            let Some(item) = effects.iter().find(|e| e.start.id == span.effect) else {
                continue;
            };
            let key = (span.system, run.renderer as u32);
            let Ok(at) = item
                .sprites
                .binary_search_by_key(&key, |s| (s.system, s.renderer))
            else {
                continue;
            };
            if self.sprites.len() >= gemdota2_draw::MAX_PARTICLE_DRAWS {
                outcome.dropped_spans = outcome.dropped_spans.saturating_add(1);
                continue;
            }
            let mut draw = item.sprites[at].draw;
            draw.count = span.count;
            draw.alpha_scale *= run.strength * run.scales.alpha;
            draw.radius_scale *= run.scales.radius;
            draw.tint(run.scales.tint.to_array());
            draw.clock = SpriteClock {
                age: run.age,
                step: run.step,
            };
            if let (Some(proxy), Some(at)) = (&mut draw.look.visibility, run.sighted_at) {
                proxy.center = at.to_array();
            }
            self.sprites.push(LiveSprite {
                effect: span.effect,
                system: span.system,
                draw,
            });
        }
        // What lies on the ground lies under all that is in the air, whichever began first.
        self.sprites.sort_by_key(|sprite| !is_decal(&sprite.draw));
        let (models, blobs, lights, paints) = (
            &mut self.models,
            &mut self.blobs,
            &mut self.lights,
            &mut self.paints,
        );
        eval.render_objects(|effect, system, batch| {
            let uses_alpha = batch.system.definition().writes_alpha();
            let mut blob_batch: Option<LiveBlob> = None;
            for sample in batch.samples() {
                let key = ParticleKey {
                    effect,
                    system,
                    renderer: batch.ordinal as u32,
                    birth: sample.birth,
                };
                match sample.primitive {
                    Primitive::Light { start_falloff } => {
                        lights.extend(light_of(&sample, start_falloff, lights.len()));
                    }
                    Primitive::Model { .. } => models.extend(model_of(&sample, key, uses_alpha)),
                    Primitive::Status(look) => paints.push(LivePaint { key, look }),
                    Primitive::Blob {
                        material,
                        cube_width,
                        cutoff_radius,
                        render_radius,
                    } if sample.alpha > 0.0 && sample.position.is_finite() => {
                        let entry = blob_batch.get_or_insert_with(|| LiveBlob {
                            effect,
                            system,
                            renderer: batch.ordinal as u32,
                            material,
                            cube_width,
                            cutoff_radius,
                            render_radius,
                            points: Vec::new(),
                        });
                        entry.points.push(BlobPoint {
                            position: sample.position.to_array(),
                            radius: sample.radius,
                            color: linear(sample.color),
                            alpha: sample.alpha.clamp(0.0, 1.0),
                        });
                    }
                    _ => {}
                }
            }
            if let Some(blob) = blob_batch
                && !blob.points.is_empty()
            {
                blobs.push(blob);
            }
        });
        self.models.sort_unstable_by_key(|model| model.key);
        self.blobs
            .sort_unstable_by_key(|b| (b.effect, b.system, b.renderer));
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

/// The moments up to `now` that an evaluator which was last at `last` has to see: the present one, and
/// those at which an effect was told something long enough ago for it to show.
fn moments(cues: &[ParticleCue], last: Option<i64>, now: i64) -> impl Iterator<Item = i64> {
    /// As late as nobody sees it, in microseconds.
    const UNSEEN: i64 = 100_000;
    /// Most of them that are seen one by one. What was told before the first is told there.
    const MOST: usize = 16;
    let mut missed: Vec<_> = cues.iter().map(|cue| cue.at.micros()).collect();
    missed.sort_unstable();
    missed.retain(|&at| last.is_some_and(|last| last < at) && at <= now - UNSEEN);
    missed.dedup_by(|next, kept| *next - *kept < UNSEEN);
    let first = missed.len().saturating_sub(MOST);
    missed.into_iter().skip(first).chain([now])
}

/// Spawns what has begun by `moment` and moves everything on to it, with what was told `since` the
/// moment before. False if nothing of it could be moved.
fn advance(
    eval: &mut Evaluator,
    effects: &[LiveEffectInput<'_>],
    cues: &[ParticleCue],
    [since, moment]: [i64; 2],
    max_bytes: u64,
    outcome: &mut LiveDispatchOutcome,
) -> bool {
    // Report and retire spawn failures immediately.
    for item in effects
        .iter()
        .filter(|item| item.start.at.micros() <= moment)
    {
        let id = item.start.id;
        if eval.effect_ids().any(|known| known == id) || outcome.finished.contains(&id) {
            continue;
        }
        let is_told_now = cues.iter().any(|cue| cue.effect == id);
        if item.is_let_go && !is_told_now {
            outcome.finished.push(id);
            continue;
        }
        let launch = Launch {
            definition: Arc::clone(&item.definition),
            start: item.start,
            points: item.launch.unwrap_or(item.points),
        };
        if eval.spawn(launch, max_bytes).is_err() {
            outcome.spawn_failures = outcome.spawn_failures.saturating_add(1);
            outcome.finished.push(id);
        }
    }

    // Dispatch with per-effect isolation on `Reversed(id)`, `IntervalTooLong(id)`,
    // and command-buffer budget `Capacity` (retire newest effect, never wipe older live FX).
    let told = cues
        .iter()
        .filter(|cue| (since..=moment).contains(&cue.at.micros()));
    let told: Vec<_> = told.collect();
    for _ in 0..=effects.len().max(1) {
        let mut ordered_points: Vec<ParticleControlPoints> = Vec::new();
        let mut valid_ids: Vec<ParticleEffectId> = Vec::new();
        for id in eval.effect_ids() {
            if let Some(item) = effects.iter().find(|e| e.start.id == id) {
                ordered_points.push(item.points.clone());
                valid_ids.push(id);
            }
        }
        if valid_ids.is_empty() {
            return true;
        }
        let known = told.iter().filter(|cue| valid_ids.contains(&cue.effect));
        let actions: Vec<_> = known.map(|cue| (cue.effect, cue.action)).collect();
        match eval.dispatch_bounded(
            ParticleGameTime::from_micros(moment),
            &ordered_points,
            &actions,
            None,
            max_bytes,
            |_| {},
        ) {
            Ok(_) => return true,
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
                let Some(&newest) = valid_ids.last() else {
                    break;
                };
                eval.retire(newest);
                outcome.spawn_failures = outcome.spawn_failures.saturating_add(1);
                if !outcome.finished.contains(&newest) {
                    outcome.finished.push(newest);
                }
            }
            Err(_) => break,
        }
    }
    let leftover: Vec<ParticleEffectId> = eval.effect_ids().collect();
    eval.clear();
    outcome.global_wipes = outcome.global_wipes.saturating_add(1);
    for id in leftover {
        if !outcome.finished.contains(&id) {
            outcome.finished.push(id);
        }
    }
    false
}

/// As opaque as a model gets that casts no shadow: what one can see through casts none.
const SEE_THROUGH: f32 = 254.0 / 255.0;

/// First identity of the lights particles cast, above any a map places.
const PARTICLE_LIGHT_BASE: u32 = 1 << 31;

/// A stock particle colour, which is authored in gamma space, as linear light.
fn linear(color: Vec3) -> [f32; 3] {
    color.to_array().map(|v| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.040_45 {
            v / 12.92
        } else {
            libm::powf((v + 0.055) / 1.055, 2.4)
        }
    })
}

fn light_of(sample: &Sample, start_falloff: f32, index: usize) -> Option<PointLightDraw> {
    let color = linear(sample.color).map(|v| v * sample.alpha);
    let lit = sample.radius > 0.0
        && sample.radius.is_finite()
        && sample.position.is_finite()
        && color.iter().all(|v| v.is_finite())
        && color.iter().any(|v| *v > 0.0);
    lit.then(|| PointLightDraw {
        id: PARTICLE_LIGHT_BASE + index as u32,
        origin: sample.position.to_array(),
        color,
        radius: sample.radius,
        start_falloff: start_falloff.clamp(0.0, 1.0),
    })
}

fn model_of(sample: &Sample, key: ParticleKey, uses_alpha: bool) -> Option<LiveModel> {
    let Primitive::Model {
        asset,
        material,
        skin,
        parts,
        offset,
        scale,
        rotation,
        playing,
        casts_shadow,
        among_siblings,
        center_offset,
        variables,
        ..
    } = sample.primitive
    else {
        return None;
    };
    // An instance has one scale. The few models stretched along an axis take the mean.
    let scale = (scale.x + scale.y + scale.z) / 3.0;
    let position = sample.position + rotation * (offset * scale);
    let [r, g, b] = linear(sample.color);
    let alpha = if casts_shadow {
        sample.alpha.clamp(0.0, 1.0)
    } else {
        sample.alpha.clamp(0.0, SEE_THROUGH)
    };
    let shown = scale > 0.0
        && scale.is_finite()
        && position.is_finite()
        && rotation.is_finite()
        && sample.alpha > 0.0;
    shown.then(|| LiveModel {
        key,
        asset,
        material,
        skin,
        parts,
        position: position.to_array(),
        rotation: rotation.to_array(),
        scale,
        tint: [r, g, b, alpha],
        is_laid: among_siblings,
        is_faint: sample.alpha < SEE_THROUGH,
        uses_alpha,
        center_offset,
        playing,
        variables,
    })
}

/// The end of a `Q0.16` bracket.
pub(crate) const WHOLE: u32 = 65536;

/// Vertices an instance draws, and the instances a span of `count` rows draws.
fn sprite_calls(draw: &SpriteDraw) -> (u32, u32) {
    match draw.look.shape {
        SpriteShape::Card | SpriteShape::Decal(_) | SpriteShape::Trail(_) => (6, draw.count),
        SpriteShape::Rope(rope) => (
            6 * u32::from(rope.pieces),
            if rope.closed {
                draw.count
            } else {
                draw.count - 1
            },
        ),
    }
}

fn is_decal(draw: &SpriteDraw) -> bool {
    matches!(draw.look.shape, SpriteShape::Decal(_))
}

fn feeds_bloom(draw: &SpriteDraw) -> bool {
    draw.look.bloom_only && draw.blend != Blend::Mod2x
}

/// Inverse scale and centred offset of a texture, as the shader applies them to a card.
fn texture_transform(mix: TextureMix) -> [f32; 4] {
    let inverse = |v: f32| if v == 0.0 { 1.0 } else { v.recip() };
    let centred = |v: f32| (v + 0.5).rem_euclid(1.0);
    [
        inverse(mix.scale[0]),
        inverse(mix.scale[1]),
        centred(mix.offset[0]),
        centred(mix.offset[1]),
    ]
}

/// `sequences` are those of the base texture's sheet and of its layer's. `has_depth` when the
/// scene's own depth is there to look for the draw's proxy in.
fn sprite_style(
    draw: &SpriteDraw,
    first: u32,
    sequences: [u32; 2],
    has_depth: bool,
) -> GpuSpriteStyle {
    let look = &draw.look;
    let mut switches = 0;
    let mut set = |on: bool, bit: u32| switches |= if on { bit } else { 0 };
    set(draw.ignore_fow, SPRITE_IGNORE_FOW);
    set(draw.blend == Blend::Mod2x, SPRITE_MOD2X);
    // What scales the scene is never held to white: stock has no such card.
    set(look.saturate && draw.blend != Blend::Mod2x, SPRITE_SATURATE);
    set(look.gamma_colors, SPRITE_GAMMA);
    set(look.ignore_depth, SPRITE_IGNORE_DEPTH);
    set(look.playback.blend_frames, SPRITE_BLEND_FRAMES);
    set(look.size_limits.is_some(), SPRITE_LIMITS);
    set(look.layer.is_some(), SPRITE_LAYER);
    set(look.projected, SPRITE_PROJECTED);
    set(look.lit, SPRITE_LIT);
    set(look.bend.is_some(), SPRITE_BENDS);
    set(look.feather.is_some() && has_depth, SPRITE_FEATHERS);
    let rate = match look.playback.rate {
        SheetRate::Sequences(rate) => rate,
        SheetRate::Frames(rate) => {
            set(true, SPRITE_FRAMES_A_SECOND);
            rate
        }
    };
    let (mut line, mut ends, mut tail) = ([0.0; 4], [0.0; 4], [0.0; 4]);
    let shape = match look.shape {
        SpriteShape::Card => 0,
        // With nothing to be laid on it is as flat as a card.
        SpriteShape::Decal(_) if !has_depth => 0,
        SpriteShape::Decal(decal) => {
            let [below, above] = decal.reach.unwrap_or_default();
            let [none, whole] = decal.slope.unwrap_or_default();
            line = [below, above, none, whole];
            [ends[0], ends[1]] = decal.rim.unwrap_or_default();
            ends[2] = f32::from(decal.keeps_opaque);
            SHAPE_DECAL << 8
        }
        SpriteShape::Trail(trail) => {
            set(trail.per_step, SPRITE_PER_STEP);
            line = [trail.least, trail.most, trail.length_scale, trail.fade_in];
            ends = [
                trail.radius_to_length,
                trail.forward_shift,
                trail.head_radius,
                trail.tail_radius,
            ];
            let [r, g, b] = trail.tail_color;
            tail = [r, g, b, trail.tail_alpha];
            SHAPE_TRAIL << 8
        }
        SpriteShape::Rope(rope) => {
            set(rope.closed, SPRITE_CLOSED);
            line[0] = rope.texture_length.recip();
            line[1] = rope.texture_offset + rope.texture_scroll * draw.clock.age;
            (SHAPE_ROPE << 8) | (u32::from(rope.pieces) << 16)
        }
    };
    let layer = look.layer.map_or(0, |layer| {
        (u32::from(layer.mix.channels) << 8) | (u32::from(layer.blend) << 16)
    });
    let [r, g, b] = look.color_scale;
    let [near, far] = look.feather.unwrap_or_default();
    let mut sight = [[0.0; 4]; 3];
    // Nothing stands before a proxy in a scene of particles alone.
    let mut unseen = [1.0; 2];
    if let Some(proxy) = &look.visibility {
        let [x, y, z] = proxy.center;
        let radius = if has_depth { proxy.radius } else { 0.0 };
        sight = [
            [x, y, z, radius],
            [proxy.strength, 0.0, 0.0, 0.0],
            [proxy.alpha[0], proxy.size[0], proxy.alpha[1], proxy.size[1]],
        ];
        if !has_depth {
            unseen = proxy.scales(1.0);
        }
    }
    GpuSpriteStyle {
        rect: draw.uv,
        scales: [
            draw.overbright,
            draw.radius_scale * unseen[1],
            draw.alpha_scale * unseen[0],
            1.0 + look.add_self,
        ],
        tint: [r, g, b, draw.blend.coverage()],
        flags: [draw.orientation as u32 | shape, switches, first, draw.count],
        sheet: [
            sequences[0],
            u32::from(draw.uv[0] > draw.uv[2]),
            u32::from(look.base.channels) | layer,
            sequences[1],
        ],
        limits: look.size_limits.unwrap_or_default(),
        clock: [draw.clock.age, draw.clock.step, rate, look.depth_bias],
        base_uv: texture_transform(look.base),
        layer_uv: texture_transform(look.layer.map_or(look.base, |layer| layer.mix)),
        line,
        ends,
        tail,
        proxy: sight[0],
        sight: sight[1],
        sight_scales: sight[2],
        bend: [look.bend.unwrap_or(0.0), near, far, 0.0],
    }
}

struct RowBuffers {
    capacity: u32,
    rows: wgpu::Buffer,
    sampled: wgpu::Buffer,
    motion: wgpu::Buffer,
    motion_bind: wgpu::BindGroup,
    views: ViewBinds,
}

/// What reads the scene the rows are drawn into.
struct ViewBinds {
    gauge: wgpu::BindGroup,
    draw: wgpu::BindGroup,
    depth: Option<wgpu::TextureView>,
}

/// The styles of all draws, one after the other in one buffer.
struct Styles {
    /// How many draws it is for.
    capacity: usize,
    buffer: wgpu::Buffer,
    gauge: wgpu::BindGroup,
    /// What the buffer was last given.
    written: Vec<u8>,
    /// What it was given before that, to write the next in.
    spare: Vec<u8>,
}

/// The two pages of a draw, and the sequences of their sheets.
type Sheets = ([PageId; 2], [u32; 2]);

/// What a draw reads of its pages. Draws of the same pages share it, whatever effect they are of.
struct SheetBind {
    pages: [wgpu::TextureView; 2],
    bind: wgpu::BindGroup,
    /// The last time the pool was staged with it.
    used: u64,
}

/// What a pool's draws read besides its own rows.
pub(crate) struct SpriteScene<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub frame: &'a wgpu::Buffer,
    pub fog: &'a wgpu::TextureView,
    /// None for a scene of particles alone.
    pub depth: Option<&'a wgpu::TextureView>,
    /// What all that stands in front looks like, as deep as `depth`.
    pub scene: Option<&'a wgpu::TextureView>,
    /// The picture as it is before the first of what bends the view is drawn.
    pub behind: Option<&'a wgpu::TextureView>,
    pub resident: &'a crate::resident::Resident,
}

/// Particle rows on the GPU with a style a draw. Buffers only grow while some effect lives, so a scene
/// whose effects come and go writes twice a frame and allocates nothing.
#[derive(Default)]
pub(crate) struct SpritePool {
    buffers: Option<RowBuffers>,
    styles: Option<Styles>,
    sheets: BTreeMap<Sheets, SheetBind>,
    draws: Vec<(SpriteDraw, Sheets)>,
    count: u32,
    stages: u64,
}

impl SpritePool {
    /// Offsets of uniforms are multiples of this on every device.
    const STYLE_STRIDE: usize = 256;
    /// How long the bind group of pages that are not drawn is kept, in stagings.
    const SHEETS_KEPT: u64 = 600;
    const LEAST_ROWS: u32 = 64;
    const LEAST_STYLES: usize = 64;
    const ROW_BYTES: u64 = (size_of::<Particle>() + size_of::<GpuSprite>()) as u64;

    fn bytes_of(capacity: u32, styles: usize) -> u64 {
        if capacity == 0 {
            return 0;
        }
        u64::from(capacity) * Self::ROW_BYTES
            + size_of::<GpuMotion>() as u64
            + (styles * Self::STYLE_STRIDE) as u64
    }

    fn style_offset(draw: usize) -> u32 {
        (draw * Self::STYLE_STRIDE) as u32
    }

    fn capacity(&self) -> u32 {
        self.buffers.as_ref().map_or(0, |b| b.capacity)
    }

    fn style_capacity(&self) -> usize {
        self.styles.as_ref().map_or(0, |styles| styles.capacity)
    }

    /// Upload the styles of the next draws even if they are those of the last ones.
    #[cfg(feature = "snapshot")]
    pub(crate) fn forget_styles(&mut self) {
        if let Some(styles) = &mut self.styles {
            styles.written.clear();
        }
    }

    pub(crate) fn storage_bytes(&self) -> u64 {
        Self::bytes_of(self.capacity(), self.style_capacity())
    }

    pub(crate) fn max_storage_binding_bytes(&self) -> u64 {
        u64::from(self.capacity()) * size_of::<Particle>().max(size_of::<GpuSprite>()) as u64
    }

    fn clear_active(&mut self) {
        self.draws.clear();
        self.count = 0;
    }

    /// Draws nothing until it is staged again, and lets go of the pages it drew.
    pub(crate) fn rest(&mut self) {
        self.clear_active();
        self.sheets.clear();
    }

    /// How many sets of pages it holds on to.
    #[cfg(feature = "snapshot")]
    pub(crate) fn held_sheets(&self) -> usize {
        self.sheets.len()
    }

    /// The drawn rows and their sampled positions.
    #[cfg(feature = "snapshot")]
    pub(crate) fn readback(&self) -> Option<(&wgpu::Buffer, &wgpu::Buffer, u64)> {
        let buffers = self.buffers.as_ref()?;
        Some((&buffers.rows, &buffers.sampled, u64::from(self.count)))
    }

    /// Takes `draws` over `count` rows, within `max_additional_bytes` of new storage. Rows are
    /// written by the caller. Returns the bytes uploaded and allocated.
    fn stage(
        &mut self,
        pipelines: &ParticlePipelines,
        scene: &SpriteScene<'_>,
        draws: &[SpriteDraw],
        count: u32,
        max_additional_bytes: u64,
    ) -> Result<(u64, u64), Error> {
        self.clear_active();
        let limits = Limits::portable();
        let largest = [
            limits.storage_cap() / size_of::<Particle>() as u64,
            limits.storage_cap() / size_of::<GpuSprite>() as u64,
            u64::from(limits.max_workgroups_per_dim()) * 64,
            u64::from(u32::MAX),
        ]
        .into_iter()
        .min()
        .unwrap_or(0) as u32;
        if count > largest {
            return Err(Error::Limit("GPU particle storage"));
        }
        let capacity = if count > self.capacity() {
            count.next_power_of_two().max(Self::LEAST_ROWS).min(largest)
        } else {
            self.capacity()
        };
        let styles = if draws.len() > self.style_capacity() {
            draws.len().next_power_of_two().max(Self::LEAST_STYLES)
        } else {
            self.style_capacity()
        };
        let before = self.storage_bytes();
        let after = Self::bytes_of(capacity, styles);
        if after.saturating_sub(before) > max_additional_bytes {
            return Err(Error::Limit("GPU particle storage"));
        }
        if capacity != self.capacity() {
            self.buffers = Some(RowBuffers::new(pipelines, scene, capacity));
        }
        if styles != self.style_capacity() {
            self.styles = Some(Styles::new(pipelines, scene.device, styles));
            // They hold on to the buffer before.
            self.sheets.clear();
        }
        self.stages += 1;
        let mut wanted = self.styles.as_mut().map_or_else(Vec::new, Styles::blank);
        let mut first = 0;
        for draw in draws {
            let sheets = self.bind_sheets(pipelines, scene, draw);
            let style = sprite_style(draw, first, sheets.1, scene.depth.is_some());
            wanted.extend_from_slice(bytemuck::bytes_of(&style));
            wanted.resize(wanted.len().next_multiple_of(Self::STYLE_STRIDE), 0);
            self.draws.push((*draw, sheets));
            first += draw.count;
        }
        let oldest = self.stages.saturating_sub(Self::SHEETS_KEPT);
        self.sheets.retain(|(pages, _), sheet| {
            let resident = pages.map(|page| scene.resident.page_views.get(page.get() as usize));
            sheet.used >= oldest && resident == sheet.pages.each_ref().map(Some)
        });
        self.count = count;
        let styles = self.styles.as_mut();
        let uploaded = styles.map_or(0, |styles| styles.write(scene.queue, wanted));
        Ok((uploaded, after.saturating_sub(before)))
    }

    /// Makes the bind group of a draw's pages, unless there is one.
    fn bind_sheets(
        &mut self,
        pipelines: &ParticlePipelines,
        scene: &SpriteScene<'_>,
        draw: &SpriteDraw,
    ) -> Sheets {
        let pages = [draw.page, draw.look.layer.map_or(draw.page, |l| l.page)];
        let [(sheet, under), (layer_sheet, over)] =
            pages.map(|page| scene.resident.page_sheet(page));
        let sheets = (pages, [under, over]);
        let views = pages.map(|page| &scene.resident.page_views[page.get() as usize]);
        let made = self.sheets.get_mut(&sheets);
        if let Some(made) = made.filter(|made| made.pages.each_ref() == views) {
            made.used = self.stages;
            return sheets;
        }
        if let Some(styles) = &self.styles {
            let [image, layer_image] = views;
            let bind = Sprite1 {
                image,
                style: styles.binding(),
                sheet,
                layer_image,
                layer_sheet,
            }
            .bind(scene.device, &pipelines.sheet_layout);
            let made = SheetBind {
                pages: views.map(Clone::clone),
                bind,
                used: self.stages,
            };
            self.sheets.insert(sheets, made);
        }
        sheets
    }

    fn sees(&self, depth: &wgpu::TextureView) -> bool {
        let buffers = self.buffers.as_ref();
        buffers.is_none_or(|buffers| buffers.views.depth.as_ref() == Some(depth))
    }

    /// Reads another depth from now on.
    fn look_at(&mut self, pipelines: &ParticlePipelines, scene: &SpriteScene<'_>) {
        if let Some(buffers) = &mut self.buffers {
            buffers.views = ViewBinds::new(pipelines, scene, &buffers.rows, &buffers.sampled);
        }
    }

    fn write_rows(&self, queue: &wgpu::Queue, rows: &[Particle]) -> u64 {
        let Some(buffers) = &self.buffers else {
            return 0;
        };
        let bytes = bytemuck::cast_slice(rows);
        queue.write_buffer(&buffers.rows, 0, bytes);
        bytes.len() as u64
    }

    /// Samples the rows at the Q0.16 `fraction` of their last step.
    pub(crate) fn dispatch(
        &self,
        pipelines: &ParticlePipelines,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        fraction: u32,
        timestamp_writes: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) -> bool {
        let Some(buffers) = self.buffers.as_ref().filter(|_| self.count > 0) else {
            return false;
        };
        queue.write_buffer(
            &buffers.motion,
            0,
            bytemuck::bytes_of(&GpuMotion {
                fraction: [fraction; 4],
            }),
        );
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("particle motion"),
            timestamp_writes,
        });
        pass.set_pipeline(&pipelines.motion);
        pass.set_bind_group(0, &buffers.motion_bind, &[]);
        pass.dispatch_workgroups(self.count.div_ceil(64), 1, 1);
        true
    }

    /// Works out what the vertices of a draw share, from the sampled rows and the finished depth.
    pub(crate) fn gauge(
        &self,
        pipelines: &ParticlePipelines,
        encoder: &mut wgpu::CommandEncoder,
    ) -> bool {
        let shares = |draw: &SpriteDraw| {
            draw.look.visibility.is_some() || matches!(draw.look.shape, SpriteShape::Rope(_))
        };
        let (Some(buffers), Some(styles)) = (&self.buffers, &self.styles) else {
            return false;
        };
        if !self.draws.iter().any(|(draw, _)| shares(draw)) {
            return false;
        }
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("particle gauge"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&pipelines.gauge);
        pass.set_bind_group(0, &buffers.views.gauge, &[]);
        for (index, (draw, _)) in self.draws.iter().enumerate() {
            if shares(draw) {
                pass.set_bind_group(1, &styles.gauge, &[Self::style_offset(index)]);
                pass.dispatch_workgroups(1, 1, 1);
            }
        }
        true
    }

    pub(crate) fn draw(
        &self,
        pipelines: &ParticlePipelines,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> u32 {
        self.draw_on_ground(pipelines, pass)
            + self.draw_in_air(pipelines, pass, 0..self.draws.len())
    }

    /// Draws what is laid on the ground, which lies under every model one can see through.
    pub(crate) fn draw_on_ground(
        &self,
        pipelines: &ParticlePipelines,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> u32 {
        self.draw_with(pass, |_, draw| {
            pipelines.of(draw).filter(|_| is_decal(draw))
        })
    }

    /// Draws all of these that is not laid on the ground.
    pub(crate) fn draw_in_air(
        &self,
        pipelines: &ParticlePipelines,
        pass: &mut wgpu::RenderPass<'_>,
        places: std::ops::Range<usize>,
    ) -> u32 {
        let sees_behind = self.sees_behind();
        self.draw_with(pass, |place, draw| {
            let is_drawn = !is_decal(draw) && (sees_behind || draw.look.bend.is_none());
            pipelines
                .of(draw)
                .filter(|_| is_drawn && places.contains(&place))
        })
    }

    /// The first draw that shows what is behind it, which has to be there by then.
    pub(crate) fn first_that_bends_the_view(&self) -> Option<usize> {
        let bends = |(draw, _): &(SpriteDraw, _)| draw.look.bend.is_some();
        self.draws
            .iter()
            .position(bends)
            .filter(|_| self.sees_behind())
    }

    /// A scene of particles alone has nothing behind it.
    fn sees_behind(&self) -> bool {
        let buffers = self.buffers.as_ref();
        buffers.is_some_and(|buffers| buffers.views.depth.is_some())
    }

    /// Draws what only feeds the bloom. One that scales what is behind it finds nothing there.
    fn feed_bloom(&self, pipeline: &wgpu::RenderPipeline, pass: &mut wgpu::RenderPass<'_>) -> u32 {
        self.draw_with(pass, |_, draw| feeds_bloom(draw).then_some(pipeline))
    }

    /// Draws each span that `pipeline` has one for.
    fn draw_with<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipeline: impl Fn(usize, &SpriteDraw) -> Option<&'a wgpu::RenderPipeline>,
    ) -> u32 {
        let Some(buffers) = &self.buffers else {
            return 0;
        };
        pass.set_bind_group(0, &buffers.views.draw, &[]);
        let mut first = 0;
        let mut calls = 0;
        for (index, (draw, sheets)) in self.draws.iter().enumerate() {
            let (vertices, instances) = sprite_calls(draw);
            if let Some(sheet) = self.sheets.get(sheets)
                && instances > 0
                && let Some(pipeline) = pipeline(index, draw)
            {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(1, &sheet.bind, &[Self::style_offset(index)]);
                pass.draw(0..vertices, first..first + instances);
                calls += 1;
            }
            first += draw.count;
        }
        calls
    }
}

impl RowBuffers {
    fn new(pipelines: &ParticlePipelines, scene: &SpriteScene<'_>, capacity: u32) -> Self {
        let buffer = |label, bytes: usize, usage| {
            scene.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: bytes as u64,
                usage,
                mapped_at_creation: false,
            })
        };
        let readback = super::renderer::readback();
        let rows = buffer(
            "particle rows",
            capacity as usize * size_of::<Particle>(),
            U::STORAGE | U::COPY_DST | readback,
        );
        let sampled = buffer(
            "sampled particles",
            capacity as usize * size_of::<GpuSprite>(),
            U::STORAGE | readback,
        );
        let motion = buffer(
            "particle motion",
            size_of::<GpuMotion>(),
            U::UNIFORM | U::COPY_DST,
        );
        let motion_bind = Motion0 {
            motion_at: &motion,
            rows: &rows,
            sampled: &sampled,
        }
        .bind(scene.device, &pipelines.motion_layout);
        let views = ViewBinds::new(pipelines, scene, &rows, &sampled);
        Self {
            capacity,
            rows,
            sampled,
            motion,
            motion_bind,
            views,
        }
    }
}

impl ViewBinds {
    fn new(
        pipelines: &ParticlePipelines,
        scene: &SpriteScene<'_>,
        rows: &wgpu::Buffer,
        sampled: &wgpu::Buffer,
    ) -> Self {
        let scene_depth = scene.depth.unwrap_or(&pipelines.no_depth);
        let gauge = Gauge0 {
            frame: scene.frame,
            sampled,
            scene_depth,
        };
        let draw = Sprite0 {
            frame: scene.frame,
            rows,
            sampled,
            clamp_sampler: &pipelines.clamp_sampler,
            sight: scene.fog,
            repeat_sampler: &pipelines.repeat_sampler,
            scene_depth,
            scene: scene.scene.unwrap_or(&pipelines.no_scene),
            view_behind: scene.behind.unwrap_or(&pipelines.no_scene),
        };
        Self {
            gauge: gauge.bind(scene.device, &pipelines.gauge_layouts[0]),
            draw: draw.bind(scene.device, &pipelines.scene_layout),
            depth: scene.depth.cloned(),
        }
    }
}

impl Styles {
    fn new(pipelines: &ParticlePipelines, device: &wgpu::Device, capacity: usize) -> Self {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sprite styles"),
            size: (capacity * SpritePool::STYLE_STRIDE) as u64,
            usage: U::UNIFORM | U::STORAGE | U::COPY_DST,
            mapped_at_creation: false,
        });
        let style = style_binding(&buffer);
        Self {
            capacity,
            gauge: Gauge1 { style }.bind(device, &pipelines.gauge_layouts[1]),
            buffer,
            written: Vec::new(),
            spare: Vec::new(),
        }
    }

    /// An empty list to write the styles in, which [`write`](Self::write) takes back.
    fn blank(&mut self) -> Vec<u8> {
        let mut spare = std::mem::take(&mut self.spare);
        spare.clear();
        spare
    }

    fn binding(&self) -> wgpu::BufferBinding<'_> {
        style_binding(&self.buffer)
    }

    /// Returns the bytes uploaded.
    fn write(&mut self, queue: &wgpu::Queue, wanted: Vec<u8>) -> u64 {
        let is_new = self.written != wanted;
        self.spare = wanted;
        if !is_new {
            return 0;
        }
        std::mem::swap(&mut self.written, &mut self.spare);
        queue.write_buffer(&self.buffer, 0, &self.written);
        self.written.len() as u64
    }
}

/// The part of the styles that one draw reads.
fn style_binding(buffer: &wgpu::Buffer) -> wgpu::BufferBinding<'_> {
    wgpu::BufferBinding {
        buffer,
        offset: 0,
        size: wgpu::BufferSize::new(size_of::<GpuSpriteStyle>() as u64),
    }
}

/// Particle compute & sprite render pipelines compiled ONCE at `Renderer` init.
pub(crate) struct ParticlePipelines {
    motion_layout: wgpu::BindGroupLayout,
    motion: wgpu::ComputePipeline,
    gauge_layouts: [wgpu::BindGroupLayout; 2],
    gauge: wgpu::ComputePipeline,
    scene_layout: wgpu::BindGroupLayout,
    sheet_layout: wgpu::BindGroupLayout,
    clamp_sampler: wgpu::Sampler,
    repeat_sampler: wgpu::Sampler,
    /// Bound, and never read, where a scene has no depth to give.
    no_depth: wgpu::TextureView,
    no_scene: wgpu::TextureView,
    /// Every blend whose shader output already carries its alpha.
    premultiplied: wgpu::RenderPipeline,
    mod2x: wgpu::RenderPipeline,
    module: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    compiles: u64,
}

impl ParticlePipelines {
    /// What draws a span into the picture. None for what only feeds the bloom.
    fn of(&self, draw: &SpriteDraw) -> Option<&wgpu::RenderPipeline> {
        match draw.blend {
            _ if draw.look.bloom_only => None,
            Blend::Mod2x => Some(&self.mod2x),
            _ => Some(&self.premultiplied),
        }
    }

    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let compute = |label, layouts: &[Option<&wgpu::BindGroupLayout>], source, entry_point| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline::layout(device, layouts)),
                module: &pipeline::shader(device, label, source),
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let motion_layout = Motion0::layout(device);
        let motion = compute(
            "particle motion",
            &[Some(&motion_layout)],
            include_str!(concat!(env!("OUT_DIR"), "/motion.wgsl")),
            "motion",
        );
        let gauge_layouts = [Gauge0::layout(device), Gauge1::layout(device)];
        let gauge = compute(
            "particle gauge",
            &gauge_layouts.each_ref().map(Some),
            include_str!(concat!(env!("OUT_DIR"), "/gauge.wgsl")),
            "gauge",
        );
        let scene_layout = Sprite0::layout(device);
        let sheet_layout = Sprite1::layout(device);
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
                        Some(wgpu::ColorTargetState {
                            format: texture::HDR,
                            blend: Some(blend),
                            write_mask: wgpu::ColorWrites::ALL,
                        }),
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
        let premultiplied = variant(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        // Twice the product of what is drawn and what is behind.
        let mod2x = variant(wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Dst,
                dst_factor: wgpu::BlendFactor::Src,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        });
        let nothing = |label, format| {
            let usage = wgpu::TextureUsages::TEXTURE_BINDING;
            let texture = texture::texture(device, label, [1, 1], format, usage);
            texture.create_view(&Default::default())
        };
        Self {
            motion_layout,
            motion,
            gauge_layouts,
            gauge,
            clamp_sampler: pipeline::sampler(device, false, false),
            repeat_sampler: pipeline::sampler(device, true, false),
            no_depth: nothing("no depth", texture::DEPTH),
            no_scene: nothing("no scene", texture::HDR),
            scene_layout,
            sheet_layout,
            premultiplied,
            mod2x,
            module,
            layout,
            compiles: 4,
        }
    }

    /// The pipeline for what only feeds the bloom.
    pub(crate) fn for_bloom(&self, device: &wgpu::Device) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("bloom-effects"),
            layout: Some(&self.layout),
            vertex: wgpu::VertexState {
                module: &self.module,
                entry_point: Some("billboard"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.module,
                entry_point: Some("shine"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: texture::HDR,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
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

    pub(crate) fn compiles(&self) -> u64 {
        self.compiles
    }

    /// Stage the rows of an offscreen `<DOTAParticleScenePanel>` in its own pool.
    pub(crate) fn prepare_offscreen(
        &self,
        pool: &mut SpritePool,
        scene: &SpriteScene<'_>,
        rows: &[ParticleRow],
        draws: &[SpriteDraw],
        max_additional_bytes: u64,
    ) -> Result<(u64, u64), Error> {
        if rows.is_empty() || draws.is_empty() {
            pool.rest();
            return Ok((0, 0));
        }
        pool.clear_active();
        let pages = scene.resident.page_views.len();
        let count = validate_sprite_groups(draws, pages, Some(rows.len()))?;
        let converted: Vec<Particle> = rows.iter().map(particle_from_row).collect();
        validate(&converted)?;
        let (uploaded, added) = pool.stage(self, scene, draws, count, max_additional_bytes)?;
        if scene.depth.is_some_and(|depth| !pool.sees(depth)) {
            pool.look_at(self, scene);
        }
        Ok((uploaded + pool.write_rows(scene.queue, &converted), added))
    }
}

pub(crate) struct Particles {
    pool: SpritePool,
    /// The rows are evaluated at the presented instant, not over a tick bracket.
    pub live: bool,
    pub bytes: u64,
    pub dirty: bool,
}

impl Particles {
    pub(crate) fn max_storage_binding_bytes(&self) -> u64 {
        self.pool.max_storage_binding_bytes()
    }

    #[cfg(feature = "snapshot")]
    pub(crate) fn readback(&self) -> Option<(&wgpu::Buffer, &wgpu::Buffer, u64)> {
        self.pool.readback()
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
        unused: 0.0,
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
        let scale = |v: f32| v.is_finite() && v >= 0.0;
        if g.count == 0
            || g.blend == Blend::Opaque
            || g.page.get() as usize >= page_count
            || !g.uv.iter().all(|x| (0.0..=1.0).contains(x))
            || !scale(g.overbright)
            || !scale(g.radius_scale)
            || !scale(g.alpha_scale)
            || !valid_look(&g.look, page_count)
            || !scale(g.clock.age)
            || !scale(g.clock.step)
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

fn valid_look(look: &SpriteLook, page_count: usize) -> bool {
    let finite = |values: &[f32]| values.iter().all(|v| v.is_finite());
    let mix = |mix: &TextureMix| {
        mix.channels <= gemdota2_draw::LAST_TEXTURE_CHANNELS
            && finite(&mix.scale)
            && finite(&mix.offset)
    };
    let shape = match look.shape {
        SpriteShape::Card => true,
        SpriteShape::Decal(decal) => {
            let ends = [decal.reach, decal.slope, decal.rim];
            ends.iter().flatten().all(|ends| finite(ends))
        }
        SpriteShape::Trail(t) => {
            finite(&[
                t.least,
                t.most,
                t.length_scale,
                t.fade_in,
                t.radius_to_length,
                t.forward_shift,
                t.head_radius,
                t.tail_radius,
                t.tail_alpha,
            ]) && finite(&t.tail_color)
        }
        SpriteShape::Rope(r) => {
            (1..=gemdota2_draw::MAX_ROPE_PIECES).contains(&r.pieces)
                && r.texture_length > 0.0
                && finite(&[r.texture_length, r.texture_offset, r.texture_scroll])
        }
    };
    let (SheetRate::Sequences(rate) | SheetRate::Frames(rate)) = look.playback.rate;
    shape
        && finite(&look.color_scale)
        && finite(&[look.add_self, look.depth_bias, rate])
        && look.bend.is_none_or(f32::is_finite)
        && look.feather.is_none_or(|ends| finite(&ends))
        && look.size_limits.is_none_or(|limits| finite(&limits))
        && look.visibility.is_none_or(|proxy| {
            let ranges = [
                proxy.center.as_slice(),
                &[proxy.strength],
                &proxy.alpha,
                &proxy.size,
            ];
            proxy.radius > 0.0 && proxy.radius.is_finite() && ranges.into_iter().all(finite)
        })
        && mix(&look.base)
        && look.layer.is_none_or(|l| {
            mix(&l.mix)
                && l.blend <= gemdota2_draw::LAST_LAYER_BLEND
                && (l.page.get() as usize) < page_count
        })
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
        self.stage_particles(groups, Some(rows.len()))?;
        if let Some(particles) = &mut self.particles {
            particles.pool.write_rows(&self.queue, rows);
            particles.live = false;
        }
        Ok(())
    }

    /// Points the staged particles at the depth target the next frame is drawn with.
    pub(crate) fn show_depth_to_particles(&mut self) {
        let Some(particles) = &mut self.particles else {
            return;
        };
        let depth = &self.view_state.targets.depth;
        if particles.pool.sees(depth) {
            return;
        }
        let fog = self.state.fog.create_view(&Default::default());
        let scene = SpriteScene {
            device: &self.device,
            queue: &self.queue,
            frame: &self.buffers.frame,
            fog: &fog,
            depth: Some(depth),
            scene: Some(&self.view_state.targets.hdr),
            behind: Some(&self.view_state.targets.background),
            resident: &self.resident,
        };
        let pipelines = self.render_device.particle_pipelines();
        particles.pool.look_at(&pipelines, &scene);
    }

    /// Point the main pass at `groups`. The caller supplies their rows.
    fn stage_particles(&mut self, groups: &[SpriteDraw], rows: Option<usize>) -> Result<(), Error> {
        let count = validate_sprite_groups(groups, self.resident.page_views.len(), rows)?;
        let pipelines = self.render_device.particle_pipelines();
        let fog = self.state.fog.create_view(&Default::default());
        let scene = SpriteScene {
            device: &self.device,
            queue: &self.queue,
            frame: &self.buffers.frame,
            fog: &fog,
            depth: Some(&self.view_state.targets.depth),
            scene: Some(&self.view_state.targets.hdr),
            behind: Some(&self.view_state.targets.background),
            resident: &self.resident,
        };
        let spare = self.spare_bytes();
        let particles = self.particles.get_or_insert_with(|| Particles {
            pool: SpritePool::default(),
            live: false,
            bytes: 0,
            dirty: true,
        });
        let (_, added) = particles
            .pool
            .stage(&pipelines, &scene, groups, count, spare)?;
        particles.bytes += added;
        particles.dirty = true;
        self.resident_bytes += added;
        Ok(())
    }

    pub(crate) fn copy_live(
        &mut self,
        frame: LiveParticles<'_>,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<(), Error> {
        self.state.check_epoch(frame.epoch)?;
        if frame.sprites.is_empty() {
            return self.clear_particles(frame.epoch);
        }
        let mut sources = Vec::with_capacity(frame.sprites.len());
        for sprite in frame.sprites {
            let span = frame
                .evaluator
                .spans()
                .iter()
                .find(|span| span.effect == sprite.effect && span.system == sprite.system)
                .filter(|span| span.drawable && span.count == sprite.draw.count && span.count > 0)
                .ok_or(Error::Invalid("particle span unavailable or changed"))?;
            sources.push(span.first);
        }
        let groups: Vec<_> = frame.sprites.iter().map(|s| s.draw).collect();
        self.stage_particles(&groups, None)?;
        let Some(particles) = &mut self.particles else {
            return Ok(());
        };
        particles.live = true;
        let Some(buffers) = &particles.pool.buffers else {
            return Ok(());
        };
        let stride = size_of::<Particle>() as u64;
        let mut destination = 0;
        for (first, sprite) in sources.iter().zip(frame.sprites) {
            let bytes = u64::from(sprite.draw.count) * stride;
            encoder.copy_buffer_to_buffer(
                frame.evaluator.output(),
                u64::from(*first) * stride,
                &buffers.rows,
                destination,
                bytes,
            );
            destination += bytes;
        }
        Ok(())
    }
}

impl Particles {
    /// Resamples the rows when they or the frame changed. Live rows are already at the presented
    /// instant, others are sampled at `fraction` of their bracket.
    pub fn dispatch(
        &mut self,
        pipelines: &ParticlePipelines,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        changed: bool,
        fraction: u32,
        timestamp_writes: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) -> bool {
        if !self.dirty && !changed {
            return false;
        }
        self.dirty = false;
        let fraction = if self.live { WHOLE } else { fraction };
        self.pool
            .dispatch(pipelines, queue, encoder, fraction, timestamp_writes)
    }

    pub fn gauge(&self, pipelines: &ParticlePipelines, encoder: &mut wgpu::CommandEncoder) -> bool {
        self.pool.gauge(pipelines, encoder)
    }

    pub fn draw_on_ground(
        &self,
        pipelines: &ParticlePipelines,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> u32 {
        self.pool.draw_on_ground(pipelines, pass)
    }

    pub fn draw_in_air(
        &self,
        pipelines: &ParticlePipelines,
        pass: &mut wgpu::RenderPass<'_>,
        places: std::ops::Range<usize>,
    ) -> u32 {
        self.pool.draw_in_air(pipelines, pass, places)
    }

    pub fn first_that_bends_the_view(&self) -> Option<usize> {
        self.pool.first_that_bends_the_view()
    }

    pub fn feeds_bloom(&self) -> bool {
        self.pool.draws.iter().any(|(draw, _)| feeds_bloom(draw))
    }

    pub fn feed_bloom(
        &self,
        pipeline: &wgpu::RenderPipeline,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> u32 {
        self.pool.feed_bloom(pipeline, pass)
    }
}
