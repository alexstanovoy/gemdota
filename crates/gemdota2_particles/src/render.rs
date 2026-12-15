//! Borrowed renderer batches. A renderer is published only after all named
//! resources resolve, including secondary layers and model overrides.

mod sample;
pub use sample::{Paint, Primitive, Sample};

use crate::{
    CpIndex, CpMask, ParticlePool, SystemInstance,
    bridge::{AssetId, AssetKind, Resources, stages::cp},
};
pub use gemdota2_gpu_types::effects::SpriteOrientation;
use heatel::particle as source;
use std::collections::BTreeMap;

/// Map Source 2 `ParticleOrientationChoiceList_t` into the renderer's `SpriteOrientation`.
#[must_use]
pub const fn sprite_orientation(orientation: source::Orientation) -> SpriteOrientation {
    match orientation {
        source::Orientation::ScreenZ => SpriteOrientation::ScreenZ,
        source::Orientation::WorldZ => SpriteOrientation::WorldZ,
        source::Orientation::ParticleNormal => SpriteOrientation::ParticleNormal,
        source::Orientation::ScreenToNormal => SpriteOrientation::ScreenToNormal,
        _ => SpriteOrientation::Screen,
    }
}

/// Authored scales for camera motion. The host applies falloff and combines
/// simultaneous influences after choosing the authorized camera.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq)]
pub struct ScreenShake {
    pub frequency: f32,
    pub amplitude: f32,
    pub radius: f32,
}

#[derive(serde::Serialize, Debug)]
pub struct Renderer {
    /// Authored orientation, blend, shading, animation and geometry parameters.
    pub class: source::Renderer,
    pub screen_shake: Option<ScreenShake>,
    /// Resource slots in authored order, one for every referenced path.
    pub assets: Vec<(AssetKind, AssetId)>,
    pub(crate) needs: CpMask,
    model: Option<CpIndex>,
    /// The upload stores the authored providers. This cache avoids decoding
    /// them again per particle on the CPU.
    #[serde(skip)]
    inputs: Box<sample::Inputs>,
}

impl Renderer {
    fn bound_model(&self, points: &crate::ControlPoints) -> Option<AssetId> {
        let point = &points[self.model?];
        if let source::Renderer::Models(model) = &self.class
            && let Some(name) = &model.equipment_slot
        {
            return point
                .equipment
                .as_ref()?
                .iter()
                .find(|(slot, _)| slot.as_ref() == name)
                .map(|(_, id)| *id);
        }
        point.model
    }

    pub(crate) fn compile(
        class: &source::Renderer,
        screen_shake: Option<ScreenShake>,
        resources: &impl Resources,
        missing: &mut BTreeMap<String, usize>,
    ) -> Option<Self> {
        use AssetKind::{Material, Model, Texture};
        use source::Renderer as R;
        let mut assets = Vec::new();
        let mut needs = CpMask::EMPTY;
        let mut model = None;
        let mut resolved = true;
        let mut bind = |kind, path: &str| {
            if let Some(id) = resources.resolve(kind, path) {
                assets.push((kind, id));
            } else {
                resolved = false;
                *missing.entry(path.to_owned()).or_default() += 1;
            }
        };
        let look = match class {
            R::Sprites(s) => Some(&s.look),
            R::Trails(t) => Some(&t.look),
            R::Ropes(r) => Some(&r.look),
            R::Projected(p) => {
                if p.materials.is_empty() {
                    return None;
                }
                for path in &p.materials {
                    bind(Material, path);
                }
                None
            }
            R::Models(m) => {
                if m.equipment_slot.is_some() && m.model_input.is_none() {
                    return None;
                }
                model = m.model_input.map(cp);
                if let Some(point) = model {
                    needs = needs.with(point);
                } else if m.models.is_empty() {
                    return None;
                }
                if let Some(point) = m.scale_control_point {
                    needs = needs.with(cp(point));
                }
                for (path, _) in &m.models {
                    bind(Model, path);
                }
                if let Some(path) = &m.override_material {
                    bind(Material, path);
                }
                None
            }
            R::StatusEffect(s) => {
                for path in [&s.texture_color_warp, &s.texture_detail2]
                    .into_iter()
                    .flatten()
                {
                    bind(Texture, path);
                }
                None
            }
            R::DeferredLight(_) | R::ScreenVelocityRotate { .. } => None,
            R::Unsupported(_) if screen_shake.is_some() => None,
            _ => return None,
        };
        if let Some(look) = look {
            // The build 6997 sprite-card constructor binds this stock texture
            // for an empty texture input. An explicit unresolved path stays missing.
            let texture = match look.texture.as_deref() {
                Some(path) => path,
                None if matches!(class, R::Sprites(_)) => "materials/particle/base_sprite.vtex",
                None => return None,
            };
            bind(Texture, texture);
            for layer in &look.layers {
                bind(Texture, &layer.texture);
            }
        }
        let inputs = Box::new(sample::Inputs::compile(class, screen_shake, &mut needs)?);
        resolved.then(|| Self {
            inputs,
            class: class.clone(),
            screen_shake,
            assets,
            needs,
            model,
        })
    }
}

/// One call per active renderer in tree and declaration order. No copied draw list.
pub struct Batch<'a> {
    pub renderer: &'a Renderer,
    pub system: &'a SystemInstance,
    pub particles: &'a ParticlePool,
    pub strength: f32,
    pub ordinal: usize,
    /// A preceding screen velocity rotation. Apply after projection.
    pub screen_rotation_degrees: Option<f32>,
}

impl Batch<'_> {
    pub fn variation(&self, particle: usize) -> Option<u64> {
        let id = *self.particles.draw_key().get(particle)?;
        Some(crate::math::particle_random(self.system.seed() ^ 0x44524157, id, self.ordinal).next())
    }
}

#[derive(Default, Copy, Clone, Debug, PartialEq, Eq)]
pub struct DrawCounts {
    pub batches: usize,
    pub particles: usize,
    pub missing: usize,
}

impl SystemInstance {
    pub fn render(&self, mut submit: impl FnMut(Batch<'_>)) -> DrawCounts {
        let mut counts = DrawCounts::default();
        self.submit(&mut submit, &mut counts);
        counts
    }

    fn submit(&self, submit: &mut impl FnMut(Batch<'_>), counts: &mut DrawCounts) {
        if !self.active() {
            return;
        }
        let age = self.age_micros() as f32 / 1_000_000.;
        let points = self.control_points();
        if !self.particles().is_empty() {
            let mut screen_rotation_degrees = None;
            for stage in &self.definition().renderers {
                if !stage.phase.runs(self.end_age().is_some())
                    || (stage.once && self.age_micros() != 0)
                {
                    continue;
                }
                if !self.drawable()
                    || !stage.gate.is_fed(points)
                    || (stage.function.model.is_some()
                        && stage.function.bound_model(points).is_none())
                {
                    counts.missing += 1;
                    continue;
                }
                let strength = stage.gate.strength_at(age, points);
                if strength <= 0. {
                    continue;
                }
                if let source::Renderer::ScreenVelocityRotate { forward_degrees } =
                    stage.function.class
                {
                    screen_rotation_degrees = Some(forward_degrees);
                    continue;
                }
                counts.batches += 1;
                counts.particles += self.particles().len();
                submit(Batch {
                    renderer: &stage.function,
                    system: self,
                    particles: self.particles(),
                    strength,
                    ordinal: stage.ordinal,
                    screen_rotation_degrees,
                });
            }
        }
        for child in self.children() {
            child.submit(submit, counts);
        }
    }
}
