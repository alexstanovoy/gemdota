//! Sample the inputs to each draw. Projection, material shading, sheet lookup
//! and tessellation remain with the renderer. A rope emits one vertex per live
//! particle in birth order. A trail emits its own two endpoints.

use super::{AssetId, Batch, CpMask, ModelParts, ModelVariable, Pick, Variables, cp, source};
use crate::{
    Quat, ScalarInput, Vec3, VectorInput,
    bridge::stages::{scalar_input, vector_input},
    math::{SplitMix64, particle_random, turn_by},
    ops::OperatorContext,
    scalar::ScalarContext,
};
use glam::Mat3;
use source::Renderer as R;

#[derive(Debug)]
pub(super) struct Inputs {
    surface: Option<Surface>,
    geometry: Geometry,
}

#[derive(Debug)]
struct Surface {
    radius: ScalarInput,
    alpha: ScalarInput,
    color: VectorInput,
    overbright: ScalarInput,
    add: ScalarInput,
    bias: ScalarInput,
    near: ScalarInput,
    far: ScalarInput,
}

#[derive(Debug)]
enum Geometry {
    Sprite {
        limits: [ScalarInput; 4],
    },
    Rope {
        size: ScalarInput,
        scroll: ScalarInput,
        offset: ScalarInput,
    },
    Trail {
        tail_alpha: ScalarInput,
        tail_radius: ScalarInput,
        head_radius: ScalarInput,
    },
    Projected(ScalarInput),
    Model(Box<Model>),
    Light {
        radius: ScalarInput,
        alpha: ScalarInput,
        color: VectorInput,
    },
    Status,
    ScreenRotation,
    Shake(super::ScreenShake),
    Blobs {
        cube_width: ScalarInput,
        cutoff_radius: ScalarInput,
        render_radius: ScalarInput,
    },
}

#[derive(Debug)]
struct Model {
    choice: ScalarInput,
    skin: ScalarInput,
    scale: VectorInput,
    offset: VectorInput,
    rotation: VectorInput,
    radius: ScalarInput,
    roll: ScalarInput,
    weights: Vec<u64>,
}

impl Inputs {
    pub(super) fn compile(
        class: &R,
        shake: Option<super::ScreenShake>,
        blobs: Option<&super::BlobRenderer>,
        needs: &mut CpMask,
    ) -> Option<Self> {
        let mask = std::cell::Cell::new(*needs);
        let scalar = |raw: &source::FloatInput| {
            let input = scalar_input(raw)?;
            mask.set(mask.get().union(input.reads()));
            Some(input)
        };
        let vector = |raw: &source::VectorInput| {
            let input = vector_input(raw)?;
            mask.set(mask.get().union(input.reads()));
            Some(input)
        };
        let surface = if let Some(look) = class.look() {
            Some(Surface {
                radius: scalar(&look.radius_scale)?,
                alpha: scalar(&look.alpha_scale)?,
                color: vector(&look.color_scale)?,
                overbright: scalar(&look.overbright)?,
                add: scalar(&look.add_self)?,
                bias: scalar(&look.depth_bias)?,
                near: scalar(&look.feathering_min_distance)?,
                far: scalar(&look.feathering_max_distance)?,
            })
        } else {
            None
        };
        let geometry = match class {
            R::Sprites(s) => Geometry::Sprite {
                limits: [
                    scalar(&s.min_size)?,
                    scalar(&s.max_size)?,
                    scalar(&s.start_fade_size)?,
                    scalar(&s.end_fade_size)?,
                ],
            },
            R::Trails(t) => Geometry::Trail {
                head_radius: scalar(&t.head_radius_scale)?,
                tail_radius: scalar(&t.tail_radius_scale)?,
                tail_alpha: scalar(&t.tail_alpha_scale)?,
            },
            R::Ropes(r) => Geometry::Rope {
                size: scalar(&r.texture_v_world_size)?,
                scroll: scalar(&r.texture_v_scroll_rate)?,
                offset: scalar(&r.texture_v_offset)?,
            },
            R::Projected(p) => Geometry::Projected(scalar(&p.material_selection)?),
            R::Models(m) => {
                let sum = m
                    .models
                    .iter()
                    .map(|(_, w)| f64::from(w.max(0.)))
                    .sum::<f64>();
                if m.model_input.is_none() && (!sum.is_finite() || sum <= 0.) {
                    return None;
                }
                let mut cumulative = 0.;
                let weights = m
                    .models
                    .iter()
                    .map(|(_, w)| {
                        cumulative += f64::from(w.max(0.));
                        ((cumulative / sum) * 4_294_967_296.).round() as u64
                    })
                    .collect();
                Geometry::Model(Box::new(Model {
                    choice: scalar(&m.manual_selection)?,
                    skin: scalar(&m.skin)?,
                    scale: vector(&m.component_scale)?,
                    offset: vector(&m.local_offset)?,
                    rotation: vector(&m.local_rotation)?,
                    radius: scalar(&m.radius_scale)?,
                    roll: scalar(&m.roll_scale)?,
                    weights,
                }))
            }
            R::DeferredLight(l) => Geometry::Light {
                radius: scalar(&l.radius_scale)?,
                alpha: scalar(&l.alpha_scale)?,
                color: vector(&l.color_scale)?,
            },
            R::StatusEffect(_) => Geometry::Status,
            R::ScreenVelocityRotate { .. } => Geometry::ScreenRotation,
            R::Unsupported(_) => {
                if let Some(shake) = shake {
                    Geometry::Shake(shake)
                } else {
                    let blob = blobs?;
                    mask.set(
                        mask.get()
                            .union(blob.cube_width.reads())
                            .union(blob.cutoff_radius.reads())
                            .union(blob.render_radius.reads()),
                    );
                    Geometry::Blobs {
                        cube_width: blob.cube_width.clone(),
                        cutoff_radius: blob.cutoff_radius.clone(),
                        render_radius: blob.render_radius.clone(),
                    }
                }
            }
            _ => return None,
        };
        *needs = mask.get();
        Some(Inputs { surface, geometry })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub birth: u64,
    pub position: Vec3,
    pub radius: f32,
    pub color: Vec3,
    pub alpha: f32,
    pub glow: Vec3,
    pub roll: f32,
    pub normal: Vec3,
    pub sequence: u32,
    /// Of the second texture, or how opaque what a decal shows of its texture is.
    pub second_sequence: f32,
    pub paint: Option<Paint>,
    pub primitive: Primitive,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paint {
    pub overbright: f32,
    pub add_self: f32,
    pub depth_bias: f32,
    pub feather: [f32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Primitive {
    /// Camera input, carrying the original emitter position, particle radius
    /// and envelope in Sample. No material, texture or geometry is required.
    ScreenShake(super::ScreenShake),
    Sprite {
        size: [f32; 2],
        fade: [f32; 2],
    },
    Rope {
        v: f32,
    },
    Trail {
        tail: Vec3,
        tail_alpha: f32,
        tail_radius: f32,
    },
    Decal {
        material: AssetId,
    },
    Model {
        asset: AssetId,
        /// What all of the model is drawn with instead of its own materials.
        material: Option<AssetId>,
        skin: u32,
        parts: ModelParts<u32>,
        offset: Vec3,
        rotation_degrees: Vec3,
        scale: Vec3,
        /// All that turns the model: the way the particle faces, its own angles, then
        /// `rotation_degrees`.
        rotation: Quat,
        /// None for a model that stands still.
        playing: Option<Playing>,
        casts_shadow: bool,
        among_siblings: bool,
        center_offset: bool,
        variables: Variables,
    },
    /// Shines as far as the sample's radius, as strongly as its alpha.
    Light {
        /// The share of the reach past which it starts to fade out.
        start_falloff: f32,
    },
    /// Paints who has it about them, and is nowhere itself.
    Status(crate::StatusLook),
    /// One particle contributing to a `C_OP_RenderBlobs` metaball isosurface.
    Blob {
        material: AssetId,
        cube_width: f32,
        cutoff_radius: f32,
        render_radius: f32,
    },
}

/// The moment of an animation a particle's model shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Playing {
    /// The sequence's place in the model's own list.
    pub sequence: u32,
    pub seconds: f32,
    pub looping: bool,
}

/// What the alpha, the radius and the colour of all particles of a system are multiplied by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CommonScales {
    pub alpha: f32,
    pub radius: f32,
    pub tint: Vec3,
}

impl CommonScales {
    pub const NONE: Self = Self {
        alpha: 1.0,
        radius: 1.0,
        tint: Vec3::ONE,
    };
}

impl Batch<'_> {
    /// What the system and its points have to say on how all its particles look.
    #[must_use]
    pub fn common_scales(&self) -> CommonScales {
        let Some(surface) = &self.renderer.inputs.surface else {
            return CommonScales::NONE;
        };
        let at = ScalarContext::of_system(
            self.system.control_points(),
            self.system.age_micros() as f32 / 1_000_000.,
            self.system.end_age().unwrap_or(0.),
        );
        // What draws at random is not of the system.
        let mut unused = particle_random(self.system.seed(), 0, self.ordinal);
        let [alpha, radius] = [&surface.alpha, &surface.radius].map(|scale| {
            let scale = scale
                .is_of_system()
                .then(|| scale.eval(&at, &mut unused).max(0.0));
            scale.unwrap_or(1.0)
        });
        let color = &surface.color;
        let tint = color
            .is_of_points()
            .then(|| color.eval(&at, &mut unused).max(Vec3::ZERO));
        CommonScales {
            alpha,
            radius,
            tint: tint.unwrap_or(Vec3::ONE),
        }
    }

    pub fn samples(&self) -> impl Iterator<Item = Sample> + '_ {
        let mut distance = 0.;
        // The game keeps a light for each number there is. Particles without one share the light of
        // the eldest.
        let is_shared = matches!(self.renderer.class, R::DeferredLight(_))
            && !self.system.definition().is_numbered;
        let most = if is_shared { 1 } else { usize::MAX };
        (0..self.particles.len().min(most)).filter_map(move |index| {
            if index != 0 && matches!(self.renderer.class, R::Ropes(_)) {
                distance += self.particles.pos[index].distance(self.particles.pos[index - 1]);
            }
            self.sample(index, distance)
        })
    }

    fn sample(&self, i: usize, distance: f32) -> Option<Sample> {
        let pool = self.particles;
        let context = OperatorContext {
            coefficients: Default::default(),
            points: self.system.control_points(),
            parent: None,
            seed: self.system.seed(),
            system_age: self.system.age_micros() as f32 / 1_000_000.,
            step: 0.,
            end_cap_age: self.system.end_age(),
            strength: self.strength,
        };
        let at = pool.scalar_context(i, &context);
        let mut rng = particle_random(context.seed ^ 0x44524157, pool.draw_key[i], self.ordinal);
        let mut position = pool.pos[i];
        let mut radius = pool.radius[i];
        let mut color = pool.color_rgb[i];
        let mut alpha = pool.alpha[i] * pool.alpha2[i] * self.strength;
        let mut roll = pool.rotation[i];
        let inputs = &self.renderer.inputs;
        let paint = if let Some(surface) = &inputs.surface {
            let look = self.renderer.class.look()?;
            radius *= surface.radius.eval(&at, &mut rng);
            alpha *= surface.alpha.eval(&at, &mut rng);
            color = blend(look.color_blend, color, surface.color.eval(&at, &mut rng))?;
            Some(Paint {
                overbright: surface.overbright.eval(&at, &mut rng),
                add_self: surface.add.eval(&at, &mut rng),
                depth_bias: surface.bias.eval(&at, &mut rng),
                feather: [
                    surface.near.eval(&at, &mut rng),
                    surface.far.eval(&at, &mut rng),
                ],
            })
        } else {
            None
        };
        let primitive = match (&inputs.geometry, &self.renderer.class) {
            (Geometry::Shake(scales), _) => Primitive::ScreenShake(*scales),
            (
                Geometry::Blobs {
                    cube_width,
                    cutoff_radius,
                    render_radius,
                },
                _,
            ) => Primitive::Blob {
                material: self.renderer.blob_material()?,
                cube_width: cube_width.eval(&at, &mut rng).max(1.0),
                cutoff_radius: cutoff_radius.eval(&at, &mut rng).max(1.0),
                render_radius: render_radius.eval(&at, &mut rng).max(0.5),
            },
            (Geometry::Sprite { limits }, _) => {
                let [min, max, start, end] =
                    limits.each_ref().map(|value| value.eval(&at, &mut rng));
                Primitive::Sprite {
                    size: [min, max],
                    fade: [start, end],
                }
            }
            (
                Geometry::Rope {
                    size,
                    scroll,
                    offset,
                },
                _,
            ) => {
                // A texture of no length repeats so often that its mean colour shows.
                let size = size.eval(&at, &mut rng).max(f32::EPSILON);
                Primitive::Rope {
                    v: (distance
                        + offset.eval(&at, &mut rng)
                        + at.system_age * scroll.eval(&at, &mut rng))
                        / size,
                }
            }
            (
                Geometry::Trail {
                    tail_alpha,
                    tail_radius,
                    head_radius,
                },
                R::Trails(trail),
            ) => {
                let travel = position - pool.prev_pos[i];
                let step = pool.step_time[i];
                // One that nothing moves points the way it was thrown.
                let velocity = match (travel != Vec3::ZERO, trail.ignore_dt) {
                    (true, true) => travel,
                    (true, false) if step > 0. => travel / step,
                    (false, true) => pool.vel[i] * step,
                    _ => pool.vel[i],
                };
                let direction = velocity.try_normalize()?;
                let fade = if trail.length_fade_in > 0. {
                    (at.age / trail.length_fade_in).clamp(0., 1.)
                } else {
                    1.
                };
                let length = (velocity.length() * pool.trail_length[i] * trail.length_scale * fade)
                    .clamp(trail.min_length, trail.max_length.max(trail.min_length));
                if !length.is_finite() || length <= 0. {
                    return None;
                }
                position += direction * (trail.forward_shift * length);
                let base = radius.min(length * trail.radius_to_length.max(0.));
                radius = base * head_radius.eval(&at, &mut rng);
                Primitive::Trail {
                    tail: position - direction * length,
                    tail_alpha: alpha * tail_alpha.eval(&at, &mut rng),
                    tail_radius: base * tail_radius.eval(&at, &mut rng),
                }
            }
            (Geometry::Projected(selection), _) => {
                let index =
                    (selection.eval(&at, &mut rng) as usize).min(self.renderer.assets.len() - 1);
                Primitive::Decal {
                    material: self.renderer.assets[index].1,
                }
            }
            (
                Geometry::Light {
                    radius: scale,
                    alpha: intensity,
                    color: tint,
                },
                R::DeferredLight(light),
            ) => {
                radius *= scale.eval(&at, &mut rng);
                alpha *= intensity.eval(&at, &mut rng);
                color = blend(light.color_blend, color, tint.eval(&at, &mut rng))?;
                Primitive::Light {
                    start_falloff: light.start_falloff,
                }
            }
            (Geometry::Model(model), R::Models(settings)) => {
                let asset = match self.renderer.bound_model(at.points) {
                    Some(bound) => bound,
                    None => self.renderer.assets.get(model.choose(&at, &mut rng)?)?.1,
                };
                let mut scale = model.scale.eval(&at, &mut rng);
                if !settings.ignore_radius {
                    scale *= radius * model.radius.eval(&at, &mut rng);
                }
                if let Some(point) = settings.scale_control_point {
                    scale *= at.points[cp(point)].pos;
                }
                roll *= model.roll.eval(&at, &mut rng);
                if settings.suppress_tint {
                    color = Vec3::ONE;
                }
                let rotation_degrees = model.rotation.eval(&at, &mut rng);
                let rotation = facing(settings, pool.normal[i])
                    * turn_by([pool.pitch[i], pool.yaw[i], roll])
                    * turn_by(rotation_degrees.to_array().map(f32::to_radians));
                let extras = &self.renderer.extras;
                let number = |pick: Pick| pick.number(at.current);
                Primitive::Model {
                    asset,
                    material: self.renderer.override_material(),
                    scale,
                    skin: model.skin.eval(&at, &mut rng) as u32,
                    parts: extras.parts.map(number),
                    offset: model.offset.eval(&at, &mut rng),
                    rotation_degrees,
                    rotation: rotation.normalize(),
                    casts_shadow: !extras.shadeless,
                    among_siblings: extras.among_siblings,
                    center_offset: settings.center_offset,
                    variables: Variables(extras.variables.map(|variable| {
                        let told = |variable: ModelVariable| {
                            let value = at.current.get(variable.value) * variable.scale;
                            (variable.name, value)
                        };
                        variable.map(told)
                    })),
                    playing: extras.animation.map(|animation| {
                        let scale = |field| at.current.get(field).max(0.);
                        Playing {
                            sequence: number(animation.sequence),
                            seconds: at.age
                                * animation.speed
                                * animation.speed_scale.map_or(1., scale),
                            looping: animation.looping,
                        }
                    }),
                }
            }
            (Geometry::Status, _) if i == 0 => Primitive::Status(crate::StatusLook::read(pool, i)),
            _ => return None,
        };
        Some(Sample {
            birth: pool.id[i],
            glow: pool.glow[i],
            position,
            radius,
            color,
            alpha,
            roll,
            normal: pool.normal[i],
            sequence: pool.sequence[i],
            second_sequence: pool.second_number[i],
            paint,
            primitive,
        })
    }
}

impl Model {
    fn choose(&self, at: &ScalarContext<'_>, rng: &mut SplitMix64) -> Option<usize> {
        let manual = self.choice.eval(at, rng);
        if manual >= 0. && (manual as usize) < self.weights.len() {
            return Some(manual as usize);
        }
        let draw = rng.next() >> 32;
        self.weights
            .iter()
            .position(|&cumulative| draw < cumulative)
    }
}

/// The turn that points a model's X axis (or its Z) along its particle's normal, rolled about it as
/// build 7029 does.
fn facing(settings: &source::Models, normal: Vec3) -> Quat {
    let Some(normal) = normal.try_normalize().filter(|_| !settings.ignore_normal) else {
        return Quat::IDENTITY;
    };
    let Vec3 { x, y, z } = normal;
    let aside = Vec3::new(z + y * y * (1. - z), 0., -x);
    let aside = aside
        .reject_from_normalized(normal)
        .try_normalize()
        .unwrap_or_else(|| normal.any_orthonormal_vector());
    let across = normal.cross(aside);
    Quat::from_mat3(&if settings.orient_z {
        Mat3::from_cols(across, -aside, normal)
    } else {
        Mat3::from_cols(normal, aside, across)
    })
}

fn blend(mode: source::ColorBlend, color: Vec3, scale: Vec3) -> Option<Vec3> {
    use source::ColorBlend as B;
    Some(match mode {
        B::Multiply => color * scale,
        B::Multiply2x | B::Mod2x => color * scale * 2.,
        B::Divide => color / scale.max(Vec3::splat(f32::EPSILON)),
        B::Add => color + scale,
        B::Subtract => (color - scale).max(Vec3::ZERO),
        B::Screen => Vec3::ONE - (Vec3::ONE - color) * (Vec3::ONE - scale),
        B::Max => color.max(scale),
        B::Min => color.min(scale),
        B::Replace => scale,
        B::Average => (color + scale) * 0.5,
        B::Negate => Vec3::ONE - color * scale,
        B::Luminance => color * scale.dot(Vec3::new(0.2126, 0.7152, 0.0722)),
        _ => return None,
    })
}
