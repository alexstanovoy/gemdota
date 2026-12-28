//! Borrowed renderer batches. A renderer is published only after all named
//! resources resolve, including secondary layers and model overrides.

mod sample;
pub use sample::{CommonScales, Paint, Playing, Primitive, Sample};

use crate::{
    CpIndex, CpMask, ParticleDefaults, ParticlePool, ScalarField, SystemInstance, Vec3,
    bridge::{AssetId, AssetKind, Resources, stages::cp},
    pool::Particle,
    scalar::Attributes,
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

/// Metaball isosurface renderer (`C_OP_RenderBlobs`).
#[derive(serde::Serialize, Clone, Debug)]
pub struct BlobRenderer {
    pub material: String,
    pub cube_width: crate::ScalarInput,
    pub cutoff_radius: crate::ScalarInput,
    pub render_radius: crate::ScalarInput,
}

/// Renderer parameters `class` does not carry.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq)]
pub struct RendererExtras {
    /// A rope's last particle joins its first.
    pub closed_loop: bool,
    /// It feeds the effects bloom and nothing else.
    pub bloom_only: bool,
    /// The light of the map falls on it.
    pub lit: bool,
    /// It shows what is behind it, bent by its texture: how far at most, as a share of the picture.
    pub refraction: Option<f32>,
    /// How many times larger about its middle the first texture is, and the one over it.
    pub zoom: [f32; 2],
    /// What a trail's colour is multiplied by at its two ends.
    pub head_color: Vec3,
    pub tail_color: Vec3,
    pub parts: ModelParts<Pick>,
    /// None for models that stand still.
    pub animation: Option<ModelAnimation>,
    /// Its models cast no shadow.
    pub shadeless: bool,
    /// Its models are drawn when its turn among the systems of its effect comes, and not with those
    /// of the scene.
    pub among_siblings: bool,
    pub variables: [Option<ModelVariable>; MOST_VARIABLES],
    pub visibility: Option<VisibilityInputs>,
    /// World units it is drawn nearer to the camera than it is, so that the body it glows on does not
    /// cut into it. Below nothing it is drawn behind that.
    pub camera_bias: f32,
}

/// No stock renderer tells the material of its models more than five numbers.
const MOST_VARIABLES: usize = 8;

/// A number that a particle tells the material of its model.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq)]
pub struct ModelVariable {
    /// What the material knows it by: the token of its name.
    pub name: u32,
    pub value: ScalarField,
    pub scale: f32,
}

/// What a particle tells the material of its model, by the tokens of the names.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Variables([Option<(u32, f32)>; MOST_VARIABLES]);

impl Variables {
    #[must_use]
    pub fn get(&self, name: u32) -> Option<f32> {
        let mut told = self.0.iter().flatten();
        told.find(|(own, _)| *own == name).map(|&(_, value)| value)
    }
}

/// Which mesh groups of its model a particle shows. A number the model has nothing for leaves it
/// as it usually is.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ModelParts<T> {
    /// One of its body groups at one of the choices the group has.
    Choice { group: T, choice: T },
    /// The body group that has this mesh group for a choice at that choice.
    MeshGroup(T),
    /// The mesh groups whose bits are set, and no others.
    Mask(T),
}

impl<T> ModelParts<T> {
    pub fn map<U>(self, mut number: impl FnMut(T) -> U) -> ModelParts<U> {
        match self {
            Self::Choice { group, choice } => ModelParts::Choice {
                group: number(group),
                choice: number(choice),
            },
            Self::MeshGroup(index) => ModelParts::MeshGroup(number(index)),
            Self::Mask(mask) => ModelParts::Mask(number(mask)),
        }
    }
}

impl ModelParts<Pick> {
    /// The picks no function gives a particle of its own are the same for all: the group what
    /// every particle starts with, the others 1. A model often comes second to an empty choice.
    pub(crate) fn settled(self, given: impl Fn(Pick) -> bool, start: ParticleDefaults) -> Self {
        let or = |pick, all| if given(pick) { pick } else { Pick::Always(all) };
        match self {
            Self::Choice { group, choice } => {
                let newborn = Particle::new(start, Vec3::ZERO, 0);
                let first = group.number(newborn.attributes());
                Self::Choice {
                    group: or(group, first),
                    choice: or(choice, 1),
                }
            }
            _ => self.map(|pick| or(pick, 1)),
        }
    }
}

/// A number that picks what a particle's model shows.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Always(u32),
    /// What the particle holds in an attribute.
    Scalar(ScalarField),
}

impl Pick {
    pub const SEQUENCE: Self = Self::Scalar(ScalarField::Sequence);
    pub const SECOND_SEQUENCE: Self = Self::Scalar(ScalarField::SecondSequence);

    /// The number all particles pick by, if it is one for all.
    #[must_use]
    pub const fn always(self) -> Option<u32> {
        match self {
            Self::Always(number) => Some(number),
            _ => None,
        }
    }

    fn number(self, attributes: Attributes) -> u32 {
        match self {
            Self::Always(number) => number,
            Self::Scalar(field) => attributes.get(field).max(0.) as u32,
        }
    }
}

/// How a particle's model plays one of its sequences.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq)]
pub struct ModelAnimation {
    pub sequence: Pick,
    /// Against the speed it is authored at.
    pub speed: f32,
    /// The attribute that scales the speed.
    pub speed_scale: Option<ScalarField>,
    /// It starts over at its end, whether or not the sequence is meant to.
    pub looping: bool,
}

impl ModelAnimation {
    /// The frame rate animations are authored at, which stock gives a renderer's own rate in.
    pub const AUTHORED_FRAME_RATE: f32 = 30.0;
}

/// How the share of a square about a control point that is in sight scales a renderer's particles
/// (`VisibilityInputs`).
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq)]
pub struct VisibilityInputs {
    pub point: CpIndex,
    pub radius: f32,
    /// How far from their first to their second value the scales are when all of it is in sight.
    pub strength: f32,
    pub alpha: [f32; 2],
    pub size: [f32; 2],
}

impl Default for RendererExtras {
    fn default() -> Self {
        Self {
            closed_loop: false,
            bloom_only: false,
            lit: false,
            refraction: None,
            zoom: [1.0; 2],
            head_color: Vec3::ONE,
            tail_color: Vec3::ONE,
            parts: ModelParts::Choice {
                group: Pick::Always(0),
                choice: Pick::Always(1),
            },
            animation: None,
            shadeless: false,
            among_siblings: false,
            variables: [None; MOST_VARIABLES],
            visibility: None,
            camera_bias: 0.0,
        }
    }
}

#[derive(serde::Serialize, Debug)]
pub struct Renderer {
    /// Authored orientation, blend, shading, animation and geometry parameters.
    pub class: source::Renderer,
    pub extras: RendererExtras,
    pub screen_shake: Option<ScreenShake>,
    pub blobs: Option<BlobRenderer>,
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
    /// Whether it draws something other than its particles' own cards, which takes their state
    /// on the host. The bloom takes nothing else than cards.
    #[cfg(feature = "compute")]
    pub(crate) fn draws_objects(&self) -> bool {
        !self.extras.bloom_only
            && (self.blobs.is_some()
                || matches!(
                    self.class,
                    source::Renderer::Models(_)
                        | source::Renderer::DeferredLight(_)
                        | source::Renderer::StatusEffect(_)
                ))
    }

    /// Material asset slot of a `C_OP_RenderBlobs` renderer.
    #[must_use]
    pub fn blob_material(&self) -> Option<AssetId> {
        self.blobs.as_ref()?;
        self.assets
            .iter()
            .find(|(kind, _)| *kind == AssetKind::Material)
            .map(|&(_, id)| id)
    }

    /// Whether its list holds the default items of an equipment slot, which stand in where a
    /// point holds no other. A renderer that names no slot shows a unit's own model, and lists
    /// only what an editor previews it with.
    fn lists_defaults(&self) -> bool {
        matches!(&self.class, source::Renderer::Models(models)
            if models.equipment_slot.is_some() && !models.models.is_empty())
    }

    /// Whether it takes its model from a point that holds none, with nothing to stand in.
    fn lacks_model(&self, points: &crate::ControlPoints) -> bool {
        self.model.is_some() && !self.lists_defaults() && self.bound_model(points).is_none()
    }

    /// The model of the point it takes it from.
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

    /// What its models are drawn with instead of their own materials.
    #[must_use]
    pub fn override_material(&self) -> Option<AssetId> {
        let mut assets = self.assets.iter();
        let is_of_models = matches!(self.class, source::Renderer::Models(_));
        let (_, id) = assets.find(|(kind, _)| is_of_models && *kind == AssetKind::Material)?;
        Some(*id)
    }

    pub(crate) fn compile(
        class: &source::Renderer,
        screen_shake: Option<ScreenShake>,
        blobs: Option<BlobRenderer>,
        extras: RendererExtras,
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
                model = m.model_input.map(cp);
                let listed = !m.models.is_empty();
                match model {
                    // Its list stands in for what the point lacks, see `lists_defaults`.
                    Some(_) if listed && m.equipment_slot.is_some() => {}
                    Some(point) => needs = needs.with(point),
                    None if listed => {}
                    None => return None,
                }
                if let Some(point) = m.scale_control_point {
                    needs = needs.with(cp(point));
                }
                // A renderer bound to a control point with no equipment slot draws the point's
                // runtime model; `m.models` is only an editor preview placeholder and must not be
                // required in the pack or bound at runtime.
                if model.is_none() || m.equipment_slot.is_some() {
                    for (path, _) in &m.models {
                        bind(Model, path);
                    }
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
            R::Unsupported(_) if blobs.is_some() => {
                if let Some(blob) = &blobs {
                    bind(Material, &blob.material);
                }
                None
            }
            _ => return None,
        };
        if let Some(look) = look {
            bind(Texture, look.texture.as_deref()?);
            for layer in &look.layers {
                bind(Texture, &layer.texture);
            }
        }
        let inputs = Box::new(sample::Inputs::compile(
            class,
            screen_shake,
            blobs.as_ref(),
            &mut needs,
        )?);
        resolved.then(|| Self {
            inputs,
            class: class.clone(),
            extras,
            screen_shake,
            blobs,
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

    /// Where the control point the renderer's visibility is measured at stands.
    #[must_use]
    pub fn sighted_at(&self) -> Option<Vec3> {
        let point = self.renderer.extras.visibility?.point;
        Some(self.system.control_points()[point].pos)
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
        self.submit_own(submit, counts);
        for child in self.children() {
            child.submit(submit, counts);
        }
    }

    /// One call per renderer that draws this system alone now, in declaration order.
    pub(crate) fn submit_own(&self, submit: &mut impl FnMut(Batch<'_>), counts: &mut DrawCounts) {
        if !self.active() || self.particles().is_empty() {
            return;
        }
        let age = self.age_micros() as f32 / 1_000_000.;
        let points = self.control_points();
        let mut screen_rotation_degrees = None;
        for stage in &self.definition().renderers {
            if !stage.phase.runs(self.end_age().is_some()) || (stage.once && self.age_micros() != 0)
            {
                continue;
            }
            let strength = stage.gate.strength_at(age, points);
            if strength <= 0. {
                continue;
            }
            if !self.drawable() || !stage.gate.is_fed(points) || stage.function.lacks_model(points)
            {
                counts.missing += 1;
                continue;
            }
            if let source::Renderer::ScreenVelocityRotate { forward_degrees } = stage.function.class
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{AssetId, AssetKind, Resources};

    struct EmptyResources;

    impl Resources for EmptyResources {
        fn system(&self, _path: &str) -> Result<crate::bridge::Decoded, String> {
            Err("empty".to_owned())
        }

        fn resolve(&self, _kind: AssetKind, _path: &str) -> Option<AssetId> {
            None
        }
    }

    fn model_renderer(
        model_input: Option<source::ControlPoint>,
        equipment_slot: Option<&str>,
    ) -> source::Renderer {
        source::Renderer::Models(Box::new(source::Models {
            models: vec![("models/preview.vmdl".to_owned(), 1.0)],
            model_input,
            equipment_slot: equipment_slot.map(str::to_owned),
            original_model: false,
            ignore_normal: false,
            orient_z: false,
            ignore_radius: false,
            local_scale: false,
            suppress_tint: false,
            center_offset: false,
            scale_control_point: None,
            local_offset: source::VectorInput::Literal([0.0; 3]),
            local_rotation: source::VectorInput::Literal([0.0; 3]),
            component_scale: source::VectorInput::Literal([1.0; 3]),
            manual_selection: source::FloatInput::Literal(-1.0),
            skin: source::FloatInput::Literal(0.0),
            override_material: None,
            animated: false,
            radius_scale: source::FloatInput::Literal(1.0),
            roll_scale: source::FloatInput::Literal(1.0),
        }))
    }

    #[test]
    fn runtime_cp_model_renderer_without_slot_ignores_editor_placeholder_model() {
        let cp0 = source::ControlPoint::new(0).unwrap();
        let mut missing = BTreeMap::new();
        let compiled = Renderer::compile(
            &model_renderer(Some(cp0), None),
            None,
            None,
            RendererExtras::default(),
            &EmptyResources,
            &mut missing,
        );
        let compiled = compiled.expect("runtime CP renderer must not require placeholder model");
        assert!(missing.is_empty(), "{missing:?}");
        assert!(compiled.assets.is_empty());

        let mut missing_slot = BTreeMap::new();
        assert!(
            Renderer::compile(
                &model_renderer(Some(cp0), Some("weapon")),
                None,
                None,
                RendererExtras::default(),
                &EmptyResources,
                &mut missing_slot,
            )
            .is_none(),
            "equipment_slot default model must still be resolved"
        );
        assert!(missing_slot.contains_key("models/preview.vmdl"));

        let mut missing_authored = BTreeMap::new();
        assert!(
            Renderer::compile(
                &model_renderer(None, None),
                None,
                None,
                RendererExtras::default(),
                &EmptyResources,
                &mut missing_authored,
            )
            .is_none(),
            "authored model renderer without CP input must still resolve its model"
        );
        assert!(missing_authored.contains_key("models/preview.vmdl"));
    }
}
