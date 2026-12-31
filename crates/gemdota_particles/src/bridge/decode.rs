//! Keep values the format reader would otherwise reduce to a class name.
//! Normalization is confined to the cook. Runtime instructions never see KV3.

use super::{Operator, PreEmission, attributes, overridden, undecoded, unread};
use crate::{
    CpIndex, Force, Initializer, ModelAnimation, ModelParts, ModelVariable, Moment, Pick,
    RendererExtras, ScalarField, ScalarInput, ScalarMapping, ScalarSource, SequenceOrder,
    SetMethod, TimeRange, Vec3, VectorField, VectorInput, VisibilityInputs,
    geometry::{Constraint, Path},
};
use heatel::{
    Error, Resource, Result,
    kv3::{Document, Object, Value},
    particle as source,
};
use std::collections::BTreeMap;

/// The texture the stock build starts every texture entry out with.
const BASE_SPRITE: &str = "materials/particle/base_sprite.vtex";

#[derive(Clone, Debug)]
pub struct Decoded {
    pub system: source::System,
    pub(super) pre: BTreeMap<usize, PreEmission>,
    pub(super) event_births: BTreeMap<usize, undecoded::EventBirths>,
    /// Steady emitters whose rate is for each particle of the system above, and for how many.
    pub(super) shared_rates: BTreeMap<usize, (source::Emitter, f32)>,
    pub(super) initializers: BTreeMap<usize, Initializer>,
    pub(super) forces: BTreeMap<usize, Force>,
    pub(super) operators: BTreeMap<usize, Operator>,
    pub(super) ground_orientations: BTreeMap<usize, GroundNormal>,
    /// The points that face the way others move.
    pub(super) headings: BTreeMap<usize, (CpIndex, CpIndex)>,
    pub(super) shakes: BTreeMap<usize, crate::ScreenShake>,
    pub(super) blobs: BTreeMap<usize, crate::BlobRenderer>,
    pub(super) renderer_extras: BTreeMap<usize, RendererExtras>,
    pub(super) sequence_switches: BTreeMap<usize, SequenceSwitch>,
    /// What gives particles sequences by their numbers, and the names of those at its two ends.
    pub(super) counted_sequences: BTreeMap<usize, (Initializer, [String; 2])>,
    /// The points that stay at what a particle holds, that attribute and the place of the particle.
    pub(super) holds: BTreeMap<usize, (CpIndex, VectorField, usize)>,
    pub(super) constraints: BTreeMap<usize, Constraint>,
    /// The second sequence number of a particle no function gives one.
    pub(super) second_sequence: u32,
    /// How many seconds the system has already run for when it starts.
    pub(super) head_start: f32,
    /// Its particles have a number each, by which they are told apart.
    pub(super) is_numbered: bool,
}

/// The functions that ask for the number of a particle (attribute 11 among what the library of build
/// 7029 has each of them say it reads).
const READERS_OF_THE_NUMBER: [&str; 13] = [
    "C_OP_ClientPhysics",
    "C_OP_ColorInterpolateRandom",
    "C_OP_DampenToCP",
    "C_OP_FadeIn",
    "C_OP_FadeOut",
    "C_OP_OscillateScalar",
    "C_OP_OscillateVector",
    "C_OP_PinParticleToCP",
    "C_OP_PinRopeSegmentParticleToParent",
    "C_OP_PositionLock",
    "C_OP_RampScalarLinear",
    "C_OP_RampScalarSpline",
    "C_OP_SetControlPointsToModelParticles",
];

/// Whether something of a system asks for the number of a particle, as each input does that is
/// random. The game gives them none otherwise.
fn is_numbered(system: &Value) -> bool {
    let stages = ["m_Initializers", "m_Operators", "m_ForceGenerators"];
    let functions = stages
        .iter()
        .filter_map(|stage| system.get(stage)?.as_array())
        .flatten();
    let is_on = |function: &&Value| {
        let disabled = function.get("m_bDisableOperator").and_then(Value::as_bool);
        disabled != Some(true)
    };
    functions.filter(is_on).any(|function| {
        let class = function.get("_class").and_then(Value::as_str);
        let mut inputs = function.as_object().into_iter().flat_map(Object::iter);
        class.is_some_and(|class| READERS_OF_THE_NUMBER.contains(&class))
            || inputs.any(|(_, input)| is_random(input))
    })
}

fn is_random(input: &Value) -> bool {
    let kind = input.get("m_nType").and_then(Value::as_str);
    kind.is_some_and(|kind| kind.contains("_RANDOM_"))
}

/// In seconds. The scenes of build 7029 have up to 24.
const MOST_HEAD_START: f32 = 60.0;

/// Authored settings of `C_OP_SetCPOrientationToGroundNormal`.
#[derive(Clone, Copy, Debug)]
pub(super) struct GroundNormal {
    pub(super) input: CpIndex,
    pub(super) output: CpIndex,
    pub(super) trace_length: f32,
    pub(super) trace_offset: f32,
    pub(super) stops_at_water: bool,
}

/// The sequences of the model a system draws that become others at one moment, by their names.
#[derive(Clone, Debug)]
pub(super) struct SequenceSwitch {
    pub(super) at: Moment,
    /// Those that do, and what each of them becomes. One without another is left as it is.
    pub(super) names: [Vec<String>; 2],
    /// Where a particle has its sequence, and where the other goes.
    pub(super) fields: [ScalarField; 2],
}

impl From<source::System> for Decoded {
    fn from(system: source::System) -> Self {
        Self {
            system,
            pre: BTreeMap::new(),
            event_births: BTreeMap::new(),
            shared_rates: BTreeMap::new(),
            initializers: BTreeMap::new(),
            forces: BTreeMap::new(),
            operators: BTreeMap::new(),
            ground_orientations: BTreeMap::new(),
            headings: BTreeMap::new(),
            shakes: BTreeMap::new(),
            blobs: BTreeMap::new(),
            renderer_extras: BTreeMap::new(),
            sequence_switches: BTreeMap::new(),
            counted_sequences: BTreeMap::new(),
            holds: BTreeMap::new(),
            constraints: BTreeMap::new(),
            second_sequence: 0,
            head_start: 0.0,
            is_numbered: true,
        }
    }
}

impl Decoded {
    pub fn read(resource: &Resource<'_>) -> Result<Self> {
        let document = resource
            .kv3(b"DATA")
            .ok_or_else(|| Error::malformed("vpcf", "missing KV3 DATA block"))??;
        Self::from_document(document)
    }

    pub fn from_document(mut document: Document) -> Result<Self> {
        // By their places in the file, so ahead of all that takes functions away.
        overridden::drop_overridden(&mut document);
        drop_previews(&mut document);
        let is_numbered = is_numbered(&document.root);
        for key in ["m_PreEmissionOperators", "m_Operators"] {
            normalize_groups(&mut document, key)?;
        }
        normalize_operators(&mut document);
        normalize_names(&mut document);
        normalize_paths(&mut document);
        normalize_draws(&mut document);
        normalize_inputs(&mut document);
        normalize_textures(&mut document);
        let mut decoded = Self::from(source::System::from_document(&document)?);
        let second_sequence = number(&document.root, "m_nConstantSequenceNumber1");
        decoded.second_sequence = second_sequence.map_or(0, |number| number.max(0.) as u32);
        let head_start = number(&document.root, "m_flPreSimulationTime");
        decoded.head_start = head_start.unwrap_or_default().clamp(0.0, MOST_HEAD_START);
        decoded.is_numbered = is_numbered;
        let version = decoded.system.behavior_version;
        let raw = |key: &str| {
            document
                .root
                .get(key)
                .and_then(Value::as_array)
                .unwrap_or_default()
                .iter()
                .filter(|item| {
                    !item
                        .get("m_bDisableOperator")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                })
        };
        for stage in &mut decoded.system.operators {
            if let source::Operator::RemapCpToScalar(remap) = &mut stage.class
                && remap.interpolation > 0.0
                && stage.timing.fade_in == [0.0; 2]
            {
                // For as long as the point holds one value, it comes to that as evenly as a fade.
                stage.timing.fade_in = [0.0, std::mem::take(&mut remap.interpolation)];
            }
        }
        for (ordinal, (stage, item)) in decoded
            .system
            .pre_emission
            .iter()
            .zip(raw("m_PreEmissionOperators"))
            .enumerate()
        {
            if let source::PreEmission::Unsupported(name) = &stage.class {
                if let Some(op) = undecoded::pre_emission(name, item) {
                    decoded.pre.insert(ordinal, op);
                } else if name == "C_OP_SetCPOrientationToGroundNormal"
                    && let Some(op) = ground_normal_orientation(item)
                {
                    decoded.pre.insert(ordinal, op);
                } else if name == "C_OP_RemapAverageScalarValuetoCP"
                    && let Some(op) = average(item)
                {
                    decoded.pre.insert(ordinal, op);
                }
            }
        }
        for (ordinal, (stage, item)) in decoded
            .system
            .emitters
            .iter()
            .zip(raw("m_Emitters"))
            .enumerate()
        {
            if let Some(births) = undecoded::event_births(&stage.class, item) {
                decoded.event_births.insert(ordinal, births);
            }
            if let Some(shared) = undecoded::shared_rate(&stage.class, item) {
                decoded.shared_rates.insert(ordinal, shared);
            }
        }
        for (ordinal, (stage, item)) in decoded
            .system
            .initializers
            .iter()
            .zip(raw("m_Initializers"))
            .enumerate()
        {
            if let source::Initializer::Unsupported(name) = &stage.class {
                if let Some(counted) = undecoded::counted_sequence(name, item) {
                    decoded.counted_sequences.insert(ordinal, counted);
                } else if let Some(init) =
                    initializer(name, item).or_else(|| undecoded::initializer(name, item, version))
                {
                    decoded.initializers.insert(ordinal, init);
                }
            }
            if matches!(stage.class, source::Initializer::StatusEffect(_))
                && let Some(look) = undecoded::status_look(item)
            {
                let init = Initializer::StatusEffect(Box::new(look));
                decoded.initializers.insert(ordinal, init);
            }
            if includes_water(item)
                && let Some(Initializer::Ground(mut ground)) = attributes::initializer(&stage.class)
            {
                ground.stops_at_water = true;
                let init = Initializer::Ground(ground);
                decoded.initializers.insert(ordinal, init);
            }
        }
        for (ordinal, (stage, item)) in decoded
            .system
            .forces
            .iter()
            .zip(raw("m_ForceGenerators"))
            .enumerate()
        {
            if let source::Force::Unsupported(name) = &stage.class
                && let Some(f) = force(name, item).or_else(|| undecoded::force(name, item))
            {
                decoded.forces.insert(ordinal, f);
            }
        }
        decoded.read_operators(raw("m_Operators"));
        for (ordinal, (stage, item)) in decoded
            .system
            .constraints
            .iter()
            .zip(raw("m_Constraints"))
            .enumerate()
        {
            if let source::Constraint::Unsupported(name) = &stage.class
                && let Some(constraint) = undecoded::constraint(name, item)
            {
                decoded.constraints.insert(ordinal, constraint);
            }
        }
        for (ordinal, (stage, item)) in decoded
            .system
            .renderers
            .iter()
            .zip(raw("m_Renderers"))
            .enumerate()
        {
            decoded
                .renderer_extras
                .insert(ordinal, extras(item, version));
            if let source::Renderer::Unsupported(name) = &stage.class {
                if name == "C_OP_RenderScreenShake"
                    && let Some(frequency) = literal(item, "m_flFrequencyScale", 1.)
                    && let Some(amplitude) = literal(item, "m_flAmplitudeScale", 1.)
                    && let Some(radius) = literal(item, "m_flRadiusScale", 1.)
                {
                    decoded.shakes.insert(
                        ordinal,
                        crate::ScreenShake {
                            frequency,
                            amplitude,
                            radius,
                        },
                    );
                } else if name == "C_OP_RenderBlobs"
                    && item
                        .get("m_nScaleCP")
                        .and_then(Value::as_i64)
                        .is_none_or(|cp| cp < 0)
                    && let Some(material) = item
                        .get("m_hMaterial")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    && let Some(cube_width) = undecoded::scalar_input(item, "m_cubeWidth", 1.)
                    && let Some(cutoff_radius) =
                        undecoded::scalar_input(item, "m_cutoffRadius", 3.3)
                    && let Some(render_radius) =
                        undecoded::scalar_input(item, "m_renderRadius", 1.3)
                {
                    decoded.blobs.insert(
                        ordinal,
                        crate::BlobRenderer {
                            material: material.to_owned(),
                            cube_width,
                            cutoff_radius,
                            render_radius,
                        },
                    );
                }
            }
        }
        Ok(decoded)
    }

    fn read_operators<'a>(&mut self, items: impl Iterator<Item = &'a Value>) {
        for (ordinal, (stage, item)) in self.system.operators.iter_mut().zip(items).enumerate() {
            let timing = &stage.timing;
            if let source::Operator::FadeIn { fade_time, .. } = &mut stage.class
                && (timing.fade_in, timing.fade_out) == ([0.0; 2], [0.0; 2])
            {
                // It moves the ages at which the function itself fades, and this one never does.
                fade_time.offset = [0.0; 2];
            }
            if let source::Operator::Unsupported(name) = &stage.class {
                if name == "C_OP_SetCPOrientationToGroundNormal"
                    && let Some(ground) = ground_normal(item)
                {
                    self.ground_orientations.insert(ordinal, ground);
                } else if let Some(switch) = sequence_switch(name, item) {
                    self.sequence_switches.insert(ordinal, switch);
                } else if name == "C_OP_SetCPOrientationToDirection"
                    && let Some(way) = travelled(item)
                {
                    self.headings.insert(ordinal, way);
                } else if name == "C_OP_RemapVectortoCP"
                    && let Some(hold) = undecoded::hold(item)
                {
                    self.holds.insert(ordinal, hold);
                } else if let Some(op) =
                    operator(name, item).or_else(|| undecoded::operator(name, item))
                {
                    self.operators.insert(ordinal, op);
                }
            }
            if includes_water(item)
                && let Some(Operator::Ground(mut ground)) = attributes::operator(&stage.class)
            {
                ground.stops_at_water = true;
                self.operators.insert(ordinal, Operator::Ground(ground));
            }
        }
        let mut operators = self.operators.values_mut();
        if let Some(Operator::Signal(first)) =
            operators.find(|operator| matches!(operator, Operator::Signal(_)))
        {
            first.is_first = true;
        }
    }
}

/// Whether what it puts on the ground lies on the water where there is some. It does not unless
/// told to.
fn includes_water(item: &Value) -> bool {
    item.get("m_bIncludeWater").and_then(Value::as_bool) == Some(true)
}

fn extras(item: &Value, version: i32) -> RendererExtras {
    let flag = |key: &str| item.get(key).and_then(Value::as_bool).unwrap_or(false);
    let scale = |key: &str| literal_vector(item, key).unwrap_or(Vec3::ONE);
    let inputs = item.get("VisibilityInputs");
    let camera_bias = inputs.and_then(|inputs| number(inputs, "m_flCameraBias"));
    RendererExtras {
        closed_loop: flag("m_bClosedLoop"),
        bloom_only: flag("m_bOnlyRenderInEffectsBloomPass"),
        lit: flag("m_bTintByGlobalLight"),
        // The blur an author may ask for with it is in no variant of the stock shader.
        refraction: flag("m_bRefract")
            .then(|| literal_input(item, "m_flRefractAmount", 1.0).unwrap_or(1.0)),
        zoom: [0, 1].map(|layer| zoom(item, layer)),
        head_color: scale("m_vecHeadColorScale"),
        tail_color: scale("m_vecTailColorScale"),
        parts: model_parts(item),
        animation: flag("m_bAnimated").then(|| animation(item)).flatten(),
        visibility: visibility(item).filter(|_| version >= 11 || !is_long(item)),
        camera_bias: camera_bias.unwrap_or(0.0),
        shadeless: flag("m_bDisableShadows"),
        among_siblings: flag("m_bForceDrawInterlevedWithSiblings"),
        variables: variables(item),
    }
}

/// How many times larger a texture of a renderer is about its middle.
fn zoom(item: &Value, layer: usize) -> f32 {
    let layers = item.get("m_vecTexturesInput").and_then(Value::as_array);
    let layer = layers.and_then(|layers| layers.get(layer));
    let controls = layer.and_then(|layer| layer.get("m_TextureControls"));
    let zoom = controls.and_then(|controls| literal_input(controls, "m_flZoomScale", 1.0));
    zoom.filter(|zoom| *zoom > 0.0).unwrap_or(1.0)
}

/// What the particles of a renderer tell the materials of their models.
fn variables<const MOST: usize>(item: &Value) -> [Option<ModelVariable>; MOST] {
    let listed = item.get("m_MaterialVars").and_then(Value::as_array);
    let read = |variable: &Value| {
        let name = variable.get("m_strVariable").and_then(Value::as_str)?;
        let field = variable.get("m_nVariableField").and_then(Value::as_i64);
        let field = field.map_or(Some(source::Field::SCRATCH_FLOAT), source::Field::from_id)?;
        let Pick::Scalar(value) = pick_of(field) else {
            return None;
        };
        Some(ModelVariable {
            name: heatel::sound::token(name),
            value,
            scale: literal(variable, "m_flScale", 1.0)?,
        })
    };
    let mut read = listed.into_iter().flatten().filter_map(read);
    std::array::from_fn(|_| read.next())
}

/// The picks as the author names them, see [`ModelParts::settled`].
fn model_parts(item: &Value) -> ModelParts<Pick> {
    let pick = |key: &str, absent: source::Field| {
        let named = item.get(key).and_then(Value::as_i64);
        named
            .map_or(Some(absent), source::Field::from_id)
            .map_or(Pick::Always(0), pick_of)
    };
    let choice = pick("m_nSubModelField", source::Field::SCRATCH_FLOAT);
    let kind = item.get("m_nSubModelFieldType").and_then(Value::as_str);
    let raw = item.get("m_bUseRawMeshGroup").and_then(Value::as_bool) == Some(true);
    match kind {
        Some("SUBMODEL_AS_MESHGROUP_MASK") => ModelParts::Mask(choice),
        Some("SUBMODEL_AS_MESHGROUP_INDEX") => ModelParts::MeshGroup(choice),
        None if raw => ModelParts::MeshGroup(choice),
        _ => ModelParts::Choice {
            group: pick("m_nBodyGroupField", source::Field::SEQUENCE_NUMBER),
            choice,
        },
    }
}

/// An attribute the game keeps unused holds 0.
fn pick_of(field: source::Field) -> Pick {
    match field {
        source::Field::SECOND_SEQUENCE_NUMBER => Pick::SECOND_SEQUENCE,
        _ => attributes::scalar_field(field).map_or(Pick::Always(0), Pick::Scalar),
    }
}

/// None when it is not known how fast it plays.
fn animation(item: &Value) -> Option<ModelAnimation> {
    let flag = |key: &str| item.get(key).and_then(Value::as_bool).unwrap_or(false);
    let field = |key: &str, absent: source::Field| {
        let named = item.get(key).and_then(Value::as_i64);
        named.map_or(Some(absent), source::Field::from_id)
    };
    let picks = field("m_nAnimationField", source::Field::SECOND_SEQUENCE_NUMBER)?;
    let scales = field("m_nAnimationScaleField", source::Field::TRAIL_LENGTH)?;
    let frame_rate = literal_input(
        item,
        "m_flAnimationRate",
        ModelAnimation::AUTHORED_FRAME_RATE,
    )?;
    // A frame its particle picks by hand is held.
    let speed = if flag("m_bManualAnimFrame") {
        0.
    } else {
        frame_rate / ModelAnimation::AUTHORED_FRAME_RATE
    };
    Some(ModelAnimation {
        sequence: pick_of(picks),
        speed,
        speed_scale: flag("m_bScaleAnimationRate")
            .then(|| attributes::scalar_field(scales))
            .flatten(),
        looping: flag("m_bForceLoopingAnimation"),
    })
}

/// Trails and ropes. In effects older than version 11 of the format the game passes over what they say
/// about being in sight.
fn is_long(item: &Value) -> bool {
    let class = item.get("_class").and_then(Value::as_str);
    matches!(class, Some("C_OP_RenderTrails" | "C_OP_RenderRopes"))
}

/// None unless a control point is named, which is off by default.
fn visibility(item: &Value) -> Option<VisibilityInputs> {
    let inputs = item.get("VisibilityInputs")?;
    let point = inputs.get("m_nCPin").and_then(Value::as_i64)?;
    let value = |key: &str, default: f32| number(inputs, key).unwrap_or(default);
    let radius = value("m_flProxyRadius", 1.0);
    let [least, most] = [value("m_flInputMin", 0.0), value("m_flInputMax", 1.0)];
    // Build 7029 looks for the radius between these two, and not for the share that is in sight. So an
    // eye with a radius of 0.5 and bounds of 0.25 and 1 has a third of its glow at most. Between two
    // that are the same it does not look at all, and there is all of it.
    let is_looked_at = least != most;
    let strength = if is_looked_at {
        ((radius - least) / (most - least)).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let scales = |first: f32, second: f32| [if is_looked_at { first } else { second }, second];
    Some(VisibilityInputs {
        point: usize::try_from(point).ok().and_then(CpIndex::new)?,
        radius,
        strength,
        alpha: scales(
            value("m_flAlphaScaleMin", 0.0),
            value("m_flAlphaScaleMax", 1.0),
        ),
        size: scales(
            value("m_flRadiusScaleMin", 1.0),
            value("m_flRadiusScaleMax", 1.0),
        ),
    })
}

/// A vector input that holds one value, plain or as a colour.
fn literal_vector(item: &Value, key: &str) -> Option<Vec3> {
    let input = item.get(key)?;
    match input.get("m_nType").and_then(Value::as_str)? {
        "PVEC_TYPE_LITERAL" => vector(input, "m_vLiteralValue", Vec3::ZERO),
        "PVEC_TYPE_LITERAL_COLOR" => color(input, "m_LiteralColor"),
        _ => None,
    }
}

/// Leaves every card, trail and rope the textures it draws with. An entry that is switched off
/// does not count, one that names nothing draws the base sprite every entry starts out with, and
/// so does a renderer left without any.
fn normalize_textures(document: &mut Document) {
    const TEXTURED: [&str; 3] = [
        "C_OP_RenderSprites",
        "C_OP_RenderTrails",
        "C_OP_RenderRopes",
    ];
    let is = |entry: &Value, key: &str| entry.get(key).and_then(Value::as_bool);
    let named = |item: &Value| {
        let path = item.get("m_hTexture").and_then(Value::as_str);
        path.is_some_and(|path| !path.is_empty())
    };
    let Value::Object(root) = &mut document.root else {
        return;
    };
    let Some(renderers) = root.get("m_Renderers").and_then(Value::as_array) else {
        return;
    };
    let mut renderers = renderers.to_vec();
    for renderer in &mut renderers {
        let class = renderer.get("_class").and_then(Value::as_str);
        let entries = renderer.get("m_vecTexturesInput").and_then(Value::as_array);
        // The one texture of a renderer from before the list.
        let alone = entries.is_none() && named(renderer);
        if alone || class.is_none_or(|class| !TEXTURED.contains(&class)) {
            continue;
        }
        let entries = entries.unwrap_or_default().iter();
        let mut on: Vec<_> = entries
            .filter(|entry| is(entry, "m_bEnabled") != Some(false))
            .cloned()
            .collect();
        if on.is_empty() {
            on.push(Object::new().into());
        }
        for entry in &mut on {
            // A gradient stands in for the texture.
            if named(entry) || is(entry, "m_bReplaceTextureWithGradient") == Some(true) {
                continue;
            }
            if let Value::Object(entry) = entry {
                entry.insert("m_hTexture", BASE_SPRITE);
            }
        }
        if let Value::Object(renderer) = renderer {
            renderer.insert("m_vecTexturesInput", Value::Array(on));
        }
    }
    root.insert("m_Renderers", Value::Array(renderers));
}

/// Puts a blend of two vectors in functions the reader knows: the first one set, and the second set
/// the blend's share of the way over it.
fn normalize_operators(document: &mut Document) {
    let Value::Object(root) = &mut document.root else {
        return;
    };
    let items = root.get("m_Operators").and_then(Value::as_array);
    let mut operators = Vec::new();
    for item in items.unwrap_or_default() {
        let class = item.get("_class").and_then(Value::as_str);
        let blend = (class == Some("C_OP_SetVectorAttributeToVectorExpression"))
            .then(|| blend(item))
            .flatten();
        match blend {
            Some(sets) => operators.extend(sets),
            None => operators.push(item.clone()),
        }
    }
    root.insert("m_Operators", Value::Array(operators));
}

/// Some functions run only in the editor that Valve makes effects with, such as the outline of an
/// area.
fn drop_previews(document: &mut Document) {
    const LISTS: [&str; 7] = [
        "m_PreEmissionOperators",
        "m_Emitters",
        "m_Initializers",
        "m_Operators",
        "m_ForceGenerators",
        "m_Constraints",
        "m_Renderers",
    ];
    for list in LISTS {
        rewrite(document, list, |item| {
            (!is_tools_only(item)).then(|| item.clone())
        });
    }
    // Without an attribute to copy it does nothing.
    rewrite(document, "m_Initializers", |item| {
        let class = item.get("_class").and_then(Value::as_str);
        let is_idle = class == Some("C_INIT_InitFromParentKilled")
            && item.get("m_nAttributeToCopy").is_none();
        (!is_idle).then(|| item.clone())
    });
}

pub(super) fn is_tools_only(item: &Value) -> bool {
    let state = item.get("m_nToolsState").and_then(Value::as_str);
    state == Some("PARTICLE_TOOLS_STATE_TOOLS_ONLY")
}

/// Replaces the functions of a list, or takes away those `edit` returns nothing for.
fn rewrite(document: &mut Document, list: &str, edit: impl Fn(&Value) -> Option<Value>) {
    let Value::Object(root) = &mut document.root else {
        return;
    };
    let Some(items) = root.get(list).and_then(Value::as_array) else {
        return;
    };
    let items = items.iter().filter_map(edit).collect();
    root.insert(list, Value::Array(items));
}

/// What a function reads of its particle: nothing at all is zero.
fn read_attribute(item: &Value, key: &str, absent: source::Field) -> Option<ScalarSource> {
    let read = field(item, key, absent)?;
    if read == source::Field::DISABLED {
        return Some(ScalarSource::Literal(0.));
    }
    Some(ScalarSource::Attribute {
        field: attributes::scalar_field(read)?,
        initial: false,
    })
}

/// Whether it is the push of the wind and nothing else. No map has any wind.
fn is_wind(item: &Value) -> bool {
    let samples = ["m_bSampleWater", "m_bSampleGravity"];
    item.get("_class").and_then(Value::as_str) == Some("C_OP_ExternalWindForce")
        && !samples
            .iter()
            .any(|key| item.get(key).and_then(Value::as_bool) == Some(true))
}

/// The numbers of the attribute that stands for none, and of how strongly a glow shows, which the
/// reader has no name for and nothing here draws.
const NEVER_DRAWN: [i64; 2] = [19, 23];

/// Whether what it writes is never drawn. What would read it back is not known to the bridge, so
/// no such system runs.
fn writes_nothing(item: &Value) -> bool {
    let written = ["m_nOutputField", "m_nFieldOutput"];
    let mut written = written.iter().filter_map(|key| item.get(key)?.as_i64());
    written.any(|field| NEVER_DRAWN.contains(&field))
}

/// Calls functions that are another one under a second name by the first, and takes away those
/// that do nothing here: one makes up for the lag of a server, one only names a point.
fn normalize_names(document: &mut Document) {
    rewrite(document, "m_ForceGenerators", |item| {
        (!is_wind(item)).then(|| item.clone())
    });
    for list in ["m_PreEmissionOperators", "m_Initializers", "m_Operators"] {
        rewrite(document, list, |item| {
            if writes_nothing(item) {
                return None;
            }
            let mut item = item.clone();
            let name = match item.get("_class").and_then(Value::as_str) {
                Some("C_OP_LagCompensation" | "C_OP_ForceControlPointStub") => return None,
                Some("C_OP_SetFloatCollection") => "C_OP_SetFloat",
                Some("C_INIT_InitFloatCollection") => "C_INIT_InitFloat",
                _ => return Some(item),
            };
            if let Value::Object(function) = &mut item {
                function.insert("_class", name);
            }
            Some(item)
        });
    }
}

/// Says how far from a path a particle may be in the middle of it and at its end, which are as far
/// as before that where nothing is said. The reader has no way to tell that from none at all.
fn normalize_paths(document: &mut Document) {
    rewrite(document, "m_Constraints", |item| {
        let mut item = item.clone();
        let class = item.get("_class").and_then(Value::as_str);
        if class == Some("C_OP_ConstrainDistanceToPath") {
            let mut most = number(&item, "m_flMaxDistance0").unwrap_or(100.0);
            for key in ["m_flMaxDistanceMid", "m_flMaxDistance1"] {
                most = number(&item, key)
                    .filter(|most| *most >= 0.0)
                    .unwrap_or(most);
                if let Value::Object(function) = &mut item {
                    function.insert(key, Value::Float(f64::from(most)));
                }
            }
        }
        Some(item)
    });
}

/// A function that runs once draws once, whether or not it may draw anew each time.
fn normalize_draws(document: &mut Document) {
    rewrite(document, "m_Initializers", |item| Some(drawn_once(item)));
    rewrite(document, "m_Emitters", |item| {
        let burst = item.get("_class").and_then(Value::as_str) == Some("C_OP_InstantaneousEmitter");
        Some(if burst {
            drawn_once(item)
        } else {
            item.clone()
        })
    });
}

fn drawn_once(item: &Value) -> Value {
    let Some(function) = item.as_object() else {
        return item.clone();
    };
    let inputs = function.iter().map(|(key, input)| {
        let mut input = input.clone();
        if let Value::Object(input) = &mut input
            && input.get("m_nRandomMode").is_some()
        {
            input.insert("m_nRandomMode", "PF_RANDOM_MODE_CONSTANT");
        }
        (key.to_owned(), input)
    });
    inputs.collect::<Object>().into()
}

/// The most a point's speed is told apart from, in units a second.
const TOP_SPEED: f64 = 100_000.;

/// Has the inputs come through that the reader has no kind for. The speed of a point is what a
/// function of its own puts at a point nothing else reads. The others are left to [`unread`].
fn normalize_inputs(document: &mut Document) {
    let mut speeds = BTreeMap::new();
    for list in ["m_Emitters", "m_Initializers", "m_Operators"] {
        let Value::Object(root) = &mut document.root else {
            return;
        };
        let Some(items) = root.get(list).and_then(Value::as_array) else {
            continue;
        };
        let items = items.iter().map(|item| named(item, &mut speeds, 0));
        let items = items.collect();
        root.insert(list, Value::Array(items));
    }
    let Value::Object(root) = &mut document.root else {
        return;
    };
    let before = root.get("m_PreEmissionOperators").and_then(Value::as_array);
    let mut before = before.unwrap_or_default().to_vec();
    before.extend(speeds.into_iter().map(|(point, spare)| {
        Object::from([
            ("_class", Value::from("C_OP_RemapSpeedtoCP")),
            ("m_nInControlPointNumber", Value::Int(point)),
            ("m_nOutControlPointNumber", Value::Int(spare)),
            ("m_flInputMax", Value::Float(TOP_SPEED)),
            ("m_flOutputMax", Value::Float(TOP_SPEED)),
        ])
        .into()
    }));
    if !before.is_empty() {
        root.insert("m_PreEmissionOperators", Value::Array(before));
    }
}

/// How deep an input may hold others.
const MAX_INPUT_DEPTH: usize = 8;

/// `speeds` gathers the points whose speed is read, and the point it is put at.
fn named(item: &Value, speeds: &mut BTreeMap<i64, i64>, depth: usize) -> Value {
    let Some(function) = item.as_object().filter(|_| depth < MAX_INPUT_DEPTH) else {
        return item.clone();
    };
    let inputs = function.iter();
    let mut function: Object = inputs
        .map(|(key, input)| (key.to_owned(), named(input, speeds, depth + 1)))
        .collect();
    if let Some(name) = unread::name(item) {
        function.insert("m_nType", name);
    }
    if item.get("m_nType").and_then(Value::as_str) == Some("PF_TYPE_CONTROL_POINT_SPEED") {
        let point = item.get("m_nControlPoint").and_then(Value::as_i64);
        let spare = source::MAX_CONTROL_POINT as i64 - speeds.len() as i64;
        let spare = *speeds.entry(point.unwrap_or(0)).or_insert(spare);
        function.insert("m_nType", "PF_TYPE_CONTROL_POINT_COMPONENT");
        function.insert("m_nControlPoint", Value::Int(spare));
        function.insert("m_nVectorComponent", Value::Int(0));
    }
    function.into()
}

/// Whether a function's parameter leaves it to run at every age of its system.
fn is_untimed((key, _): (&str, &Value)) -> bool {
    !key.starts_with("m_flOp") && !matches!(key, "m_nOpEndCapState" | "m_bDisableOperator")
}

/// The two set operators a blend of two vectors comes to.
fn blend(item: &Value) -> Option<[Value; 2]> {
    let blends = item.get("m_nExpression")?.as_str()? == "VECTOR_EXPRESSION_LERP";
    let known = |(key, _): (&str, &Value)| {
        !is_untimed((key, &Value::Null))
            || matches!(
                key,
                "_class"
                    | "m_Notes"
                    | "m_nExpression"
                    | "m_vInput1"
                    | "m_vInput2"
                    | "m_flLerp"
                    | "m_nOutputField"
            )
    };
    // What the second reads must not be what the first has just written.
    let reads = |key: &str| {
        let kind = item.get(key).and_then(|input| input.get("m_nType"));
        kind.and_then(Value::as_str)
            .is_some_and(|kind| kind.contains("PARTICLE"))
    };
    if !blends || !item.as_object()?.iter().all(known) || reads("m_vInput2") {
        return None;
    }
    let set = |input: &str, share: Option<&Value>| {
        let timing = item.as_object().into_iter().flat_map(Object::iter);
        let timing = timing.filter(|(key, value)| !is_untimed((key, value)));
        let mut set: Object = timing
            .map(|(key, value)| (key.to_owned(), value.clone()))
            .collect();
        set.insert("_class", "C_OP_SetVec");
        for (from, to) in [
            (input, "m_InputValue"),
            ("m_nOutputField", "m_nOutputField"),
        ] {
            if let Some(value) = item.get(from) {
                set.insert(to, value.clone());
            }
        }
        if let Some(share) = share {
            set.insert("m_Lerp", share.clone());
        }
        Value::from(set)
    };
    Some([
        set("m_vInput1", None),
        set("m_vInput2", Some(item.get("m_flLerp")?)),
    ])
}

// Build 6997 uses both integers and literal float inputs for child groups.
// PF_TYPE_LITERAL reads m_flLiteralValue regardless of inactive mapping fields,
// like the typed float-input reader. Never truncate a dynamic or fractional group.
fn normalize_groups(document: &mut Document, key: &str) -> Result<()> {
    const FIELD: &str = "m_nChildGroupID";
    let Value::Object(root) = &mut document.root else {
        return Ok(());
    };
    let Some(items) = root.get(key).and_then(Value::as_array) else {
        return Ok(());
    };
    let mut normalized = None;
    for (i, item) in items.iter().enumerate() {
        let Some(group) = item.get(FIELD).and_then(Value::as_object) else {
            continue;
        };
        if item.get("m_bDisableOperator").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let constant = group
            .get("m_nType")
            .is_none_or(|t| t.as_str() == Some("PF_TYPE_LITERAL"));
        let literal = group
            .get("m_flLiteralValue")
            .map_or(Some(0.), Value::as_f64)
            .filter(|n| constant && n.fract() == 0. && (-1.0..=65536.0).contains(n))
            .ok_or_else(|| {
                Error::malformed("vpcf", "m_nChildGroupID requires an integral literal")
            })?;
        let edited = normalized.get_or_insert_with(|| items.to_vec());
        if let Value::Object(object) = &mut edited[i] {
            object.insert(FIELD, Value::Int(literal as i64));
        }
    }
    if let Some(items) = normalized {
        root.insert(key, Value::Array(items));
    }
    Ok(())
}

pub(super) fn number(item: &Value, key: &str) -> Option<f32> {
    let n = item.get(key)?.as_f64()? as f32;
    n.is_finite().then_some(n)
}

pub(super) fn literal_input(item: &Value, key: &str, default: f32) -> Option<f32> {
    let Some(value) = item.get(key) else {
        return Some(default);
    };
    if value.as_object().is_none() {
        return number(item, key);
    }
    if value
        .get("m_nType")
        .is_some_and(|t| t.as_str() != Some("PF_TYPE_LITERAL"))
    {
        return None;
    }
    literal(value, "m_flLiteralValue", 0.)
}

pub(super) fn literal(item: &Value, key: &str, absent: f32) -> Option<f32> {
    if item.get(key).is_some() {
        number(item, key)
    } else {
        Some(absent)
    }
}

pub(super) fn vector(item: &Value, key: &str, absent: Vec3) -> Option<Vec3> {
    let Some(raw) = item.get(key) else {
        return Some(absent);
    };
    let [x, y, z] = raw.as_array()? else {
        return None;
    };
    let value = Vec3::new(x.as_f64()? as f32, y.as_f64()? as f32, z.as_f64()? as f32);
    value.is_finite().then_some(value)
}

/// A colour of 0..255 a channel.
pub(super) fn color(item: &Value, key: &str) -> Option<Vec3> {
    let [r, g, b, ..] = item.get(key)?.as_array()? else {
        return None;
    };
    let channel = |v: &Value| v.as_f64().map(|v| (v / 255.) as f32);
    Some(Vec3::new(channel(r)?, channel(g)?, channel(b)?))
}

pub(super) fn point(item: &Value, key: &str, default: usize) -> Option<CpIndex> {
    CpIndex::new(match item.get(key) {
        Some(index) => index.as_usize()?,
        None => default,
    })
}

pub(super) fn field(item: &Value, key: &str, default: source::Field) -> Option<source::Field> {
    match item.get(key) {
        Some(value) => source::Field::from_id(value.as_i64()?),
        None => Some(default),
    }
}

pub(super) fn method(item: &Value) -> Option<SetMethod> {
    match item
        .get("m_nSetMethod")
        .map_or(Some("PARTICLE_SET_REPLACE_VALUE"), Value::as_str)?
    {
        "PARTICLE_SET_REPLACE_VALUE" => Some(SetMethod::Replace),
        "PARTICLE_SET_SCALE_INITIAL_VALUE" => Some(SetMethod::ScaleInitial),
        "PARTICLE_SET_SCALE_CURRENT_VALUE" => Some(SetMethod::ScaleCurrent),
        "PARTICLE_SET_ADD_TO_INITIAL_VALUE" => Some(SetMethod::AddToInitial),
        "PARTICLE_SET_ADD_TO_CURRENT_VALUE" => Some(SetMethod::AddToCurrent),
        "PARTICLE_SET_RAMP_CURRENT_VALUE" => Some(SetMethod::RampCurrent),
        _ => None,
    }
}

/// The point another turns to face the way of, and that other.
fn travelled(item: &Value) -> Option<(CpIndex, CpIndex)> {
    Some((
        point(item, "m_nInputControlPoint", 0)?,
        point(item, "m_nOutputControlPoint", 0)?,
    ))
}

fn average(item: &Value) -> Option<PreEmission> {
    // The later form maps the mean with an input of its own.
    if item.get("m_flOutputRemap").is_some() {
        return None;
    }
    Some(PreEmission::Average {
        field: attributes::scalar_field(field(item, "m_nField", source::Field::RADIUS)?)?,
        cp: point(item, "m_nOutControlPointNumber", 1)?,
        axis: item
            .get("m_nOutVectorField")
            .map_or(Some(0), Value::as_usize)
            .filter(|axis| *axis < 3)?,
        input: ends(item, "m_flInput", 1.)?,
        output: ends(item, "m_flOutput", 1.)?,
    })
}

/// The two ends of a range that starts at 0 unless it says otherwise.
pub(super) fn ends(item: &Value, stem: &str, high: f32) -> Option<[f32; 2]> {
    Some([
        literal(item, &format!("{stem}Min"), 0.)?,
        literal(item, &format!("{stem}Max"), high)?,
    ])
}

/// Source 2 `C_OP_SetCPOrientationToGroundNormal` authored trace settings and defaults
/// (`m_nInputCP = 0`, `m_nOutputCP = 1`, `m_flMaxTraceLength = 128`, `m_flTraceOffset = 64`,
/// `m_bIncludeWater = false`).
fn ground_normal(item: &Value) -> Option<GroundNormal> {
    let (input, output) = ground_normal_cps(item)?;
    Some(GroundNormal {
        input,
        output,
        trace_length: literal(item, "m_flMaxTraceLength", 128.0)?.max(0.0),
        trace_offset: literal(item, "m_flTraceOffset", 64.0)?,
        stops_at_water: includes_water(item),
    })
}

/// Source 2 `C_OP_SetCPOrientationToGroundNormal` control-point binding:
/// schema defaults are `m_nCPInput` = 0 and `m_nCPOutput` = 1.
fn ground_normal_cps(item: &Value) -> Option<(CpIndex, CpIndex)> {
    let input = if item.get("m_nCPInput").is_some() {
        point(item, "m_nCPInput", 0)?
    } else {
        point(item, "m_nInputCP", 0)?
    };
    let output = if item.get("m_nCPOutput").is_some() {
        point(item, "m_nCPOutput", 1)?
    } else {
        point(item, "m_nOutputCP", 1)?
    };
    Some((input, output))
}

/// Source 2 `C_OP_SetCPOrientationToGroundNormal`: copies the host-supplied ground-normal
/// orientation from `m_nCPInput` (default 0) onto `m_nCPOutput` (default 1).
fn ground_normal_orientation(item: &Value) -> Option<PreEmission> {
    let (input, output) = ground_normal_cps(item)?;
    Some(PreEmission::SetControlPointOrientation {
        cp: output,
        rotation: [Vec3::ZERO; 2],
        random: false,
        head: Some(input),
        share: ScalarInput::literal(1.0),
        once: false,
    })
}

fn operator(name: &str, item: &Value) -> Option<Operator> {
    let scalar = |key, default| attributes::scalar_field(field(item, key, default)?);
    let input = |high| ends(item, "m_flInput", high);
    let output = || ends(item, "m_flOutput", 1.);
    Some(match name {
        "C_OP_DifferencePreviousParticle" if item.get("m_nFieldInput").is_none() => {
            let field = scalar("m_nFieldOutput", source::Field::ALPHA)?;
            let previous = item
                .get("m_bSetPreviousParticle")
                .map_or(Some(false), Value::as_bool)?;
            let (input, output) = (input(1.)?, output()?);
            match method(item)? {
                SetMethod::Replace => Operator::PreviousDistance {
                    field,
                    previous,
                    input,
                    output,
                },
                method => Operator::ScalePreviousDistance {
                    field,
                    previous,
                    input,
                    output,
                    method,
                },
            }
        }
        "C_OP_RemapVisibilityScalar" => Operator::Visibility {
            field: scalar("m_nFieldOutput", source::Field::ALPHA)?,
            radius_field: scalar("m_nFieldInput", source::Field::RADIUS)?,
            radius_scale: literal(item, "m_flRadiusScale", 1.)?,
            input: input(1.)?,
            output: output()?,
        },
        "C_OP_PercentageBetweenCPLerpCPs" | "C_OP_PercentageBetweenTransformLerpCPs" => {
            let flag = |key: &str, default| item.get(key).map_or(Some(default), Value::as_bool);
            let end = |key: &str, member: &str| match item.get(key) {
                Some(transform) => point(transform, "m_nControlPoint", 0),
                None => point(item, member, 0),
            };
            let output = |cp: &str, component: &str| {
                Some(ScalarInput::control_point(
                    point(item, cp, 1)?,
                    u8::try_from(point(item, component, 0)?.get()).ok()?,
                ))
            };
            Operator::Percentage {
                field: scalar("m_nFieldOutput", source::Field::RADIUS)?,
                input: input(1.)?,
                output: [
                    output("m_nOutputStartCP", "m_nOutputStartField")?,
                    output("m_nOutputEndCP", "m_nOutputEndField")?,
                ],
                start: end("m_TransformStart", "m_nStartCP")?,
                end: end("m_TransformEnd", "m_nEndCP")?,
                radial: flag("m_bRadialCheck", true)?,
                active: flag("m_bActiveRange", false)?,
                method: method(item)?,
            }
        }
        "C_OP_DistanceBetweenCPs" => Operator::ControlDistance {
            start: point(item, "m_nStartCP", 0)?,
            end: point(item, "m_nEndCP", 1)?,
            field: scalar("m_nFieldOutput", source::Field::RADIUS)?,
            input: input(128.)?,
            output: output()?,
            method: method(item)?,
        },
        "C_OP_RemapScalar" => Operator::Set {
            field: scalar("m_nFieldOutput", source::Field::RADIUS)?,
            method: SetMethod::Replace,
            input: ScalarInput {
                source: read_attribute(item, "m_nFieldInput", source::Field::ALPHA)?,
                mapping: ScalarMapping::Remap {
                    input: input(1.)?,
                    output: output()?,
                    looped: false,
                    bias: None,
                },
            },
            share: 1.,
        },
        "C_OP_ColorInterpolateRandom" if item.get("m_nFieldOutput").is_none() => {
            Operator::ColorFade {
                field: crate::VectorField::Color,
                time: TimeRange::Lifetime([
                    literal(item, "m_flFadeStartTime", 0.)?,
                    literal(item, "m_flFadeEndTime", 1.)?,
                ]),
                colors: ["m_ColorFadeMin", "m_ColorFadeMax"]
                    .map(|key| color(item, key).unwrap_or(Vec3::ONE)),
                ease: item
                    .get("m_bEaseInOut")
                    .map_or(Some(true), Value::as_bool)?,
            }
        }
        "C_OP_ReinitializeScalarEndCap" => Operator::DrawAtEndCap {
            field: scalar("m_nFieldOutput", source::Field::RADIUS)?,
            range: output()?,
        },
        "C_OP_RemapCPOrientationToYaw" => Operator::PointYaw {
            cp: point(item, "m_nCP", 0)?,
            field: scalar("m_nFieldOutput", source::Field::YAW)?,
            offset: literal(item, "m_flRotOffset", 0.)?.to_radians(),
            strength: literal(item, "m_flSpinStrength", 1.)?,
        },
        "C_OP_RotateVector" => Operator::RotateVector {
            field: attributes::vector_field(field(item, "m_nFieldOutput", source::Field::NORMAL)?)?,
            axes: [
                vector(item, "m_vecRotAxisMin", Vec3::Z)?,
                vector(item, "m_vecRotAxisMax", Vec3::Z)?,
            ],
            rates: [
                literal(item, "m_flRotRateMin", 180.)?,
                literal(item, "m_flRotRateMax", 180.)?,
            ]
            .map(f32::to_radians),
            normalize: item
                .get("m_bNormalize")
                .map_or(Some(true), Value::as_bool)?,
        },
        _ => return None,
    })
}

/// None for one that names another model than its system draws.
fn sequence_switch(name: &str, item: &Value) -> Option<SequenceSwitch> {
    let at = match name {
        "C_OP_RemapNamedModelSequenceOnceTimed" => once_at(item)?,
        "C_OP_RemapNamedModelSequenceEndCap" => Moment::EndCap,
        _ => return None,
    };
    let names = |key: &str| -> Option<Vec<String>> {
        let names = item.get(key)?.as_array()?.iter();
        names.map(|name| Some(name.as_str()?.to_owned())).collect()
    };
    let field = |key: &str, absent| attributes::scalar_field(field(item, key, absent)?);
    let is_drawn = item.get("m_bModelFromRenderer").and_then(Value::as_bool);
    is_drawn.filter(|is_drawn| *is_drawn)?;
    Some(SequenceSwitch {
        at,
        names: [names("m_inNames")?, names("m_outNames")?],
        fields: [
            field("m_nFieldInput", source::Field::SEQUENCE_NUMBER)?,
            field("m_nFieldOutput", source::Field::RADIUS)?,
        ],
    })
}

/// When a function that acts once does.
pub(super) fn once_at(item: &Value) -> Option<Moment> {
    let after = literal(item, "m_flRemapTime", 1.)?;
    let is_own = item.get("m_bProportional").and_then(Value::as_bool);
    let phase = item.get("m_nOpEndCapState").and_then(Value::as_str);
    Some(if is_own == Some(true) {
        Moment::ShareOfLife(after)
    } else {
        Moment::SystemAge {
            after,
            in_end_cap: phase == Some("PARTICLE_ENDCAP_ENDCAP_ON"),
        }
    })
}

pub(super) fn path(params: &Value) -> Option<Path> {
    let mid = params
        .get("m_nMidControlPointNumber")
        .map_or(Some(-1), Value::as_i64)?;
    let bulge_control = params
        .get("m_nBulgeControl")
        .map_or(Some(0), Value::as_usize)?;
    Some(Path {
        start: point(params, "m_nStartControlPointNumber", 0)?,
        end: point(params, "m_nEndControlPointNumber", 0)?,
        mid: if mid == -1 {
            None
        } else {
            Some(CpIndex::new(usize::try_from(mid).ok()?)?)
        },
        offsets: [
            vector(params, "m_vStartPointOffset", Vec3::ZERO)?,
            vector(params, "m_vMidPointOffset", Vec3::ZERO)?,
            vector(params, "m_vEndOffset", Vec3::ZERO)?,
        ],
        midpoint: literal(params, "m_flMidPoint", 0.5)?,
        bulge: literal(params, "m_flBulge", 0.)?,
        bulge_control: u8::try_from(bulge_control).ok()?.min(2),
    })
}

fn initializer(name: &str, item: &Value) -> Option<Initializer> {
    Some(match name {
        "C_INIT_CreateAlongPath" => Initializer::AlongPath {
            path: path(item.get("m_PathParams")?)?,
            spread: literal(item, "m_fMaxDistance", 0.)?.max(0.),
        },
        "C_INIT_CreatePhyllotaxis" => {
            let plain = item.as_object()?.iter().all(|(key, _)| {
                matches!(
                    key,
                    "_class"
                        | "m_nControlPointNumber"
                        | "m_nScaleCP"
                        | "m_fRadCentCore"
                        | "m_fRadPerPoint"
                        | "m_fRadPerPointTo"
                        | "m_fpointAngle"
                        | "m_fsizeOverall"
                        | "m_fMinRad"
                        | "m_fDistBias"
                        | "m_bUseLocalCoords"
                )
            });
            if !plain {
                return None;
            }
            let scale_cp = match item.get("m_nScaleCP") {
                None => None,
                Some(v) => {
                    let raw = v.as_i64()?;
                    if raw < 0 {
                        None
                    } else {
                        Some(CpIndex::new(usize::try_from(raw).ok()?)?)
                    }
                }
            };
            let growth = literal(item, "m_fRadPerPoint", 1.)?.abs();
            let growth_to = literal(item, "m_fRadPerPointTo", -1.)?;
            Initializer::Phyllotaxis {
                cp: point(item, "m_nControlPointNumber", 0)?,
                local: item.get("m_bUseLocalCoords").and_then(Value::as_bool) == Some(true),
                bias: literal(item, "m_fDistBias", 0.5)?,
                scale_cp,
                core: literal(item, "m_fRadCentCore", 0.)?,
                size: literal(item, "m_fsizeOverall", 60.)?.abs(),
                turn: literal(item, "m_fpointAngle", 137.508)?.to_radians(),
                smallest: literal(item, "m_fMinRad", 0.25)?,
                growth,
                growth_to: (growth_to >= 0.).then_some(growth_to),
            }
        }
        "C_INIT_RemapQAnglesToRotation" => Initializer::PointAngles {
            cp: point(item, "m_nCP", 0)?,
            offset: Vec3::ZERO,
        },
        "C_INIT_RandomNamedModelMeshGroup" => {
            let field = field(item, "m_nFieldOutput", source::Field::SEQUENCE_NUMBER)?;
            let names = item.get("m_names")?.as_array()?;
            let indices: Option<Vec<u32>> = names.iter().map(mesh_group).collect();
            let flag = |key: &str| item.get(key).and_then(Value::as_bool) == Some(true);
            if field != source::Field::SEQUENCE_NUMBER || names.is_empty() || flag("m_bLinear") {
                return None;
            }
            Initializer::NamedSequence {
                indices: indices?.into(),
                field: ScalarField::Sequence,
                order: if flag("m_bShuffle") {
                    SequenceOrder::Shuffled
                } else {
                    SequenceOrder::Random
                },
            }
        }
        "C_INIT_RemapScalarToVector" => {
            let plain = ["m_flStartTime", "m_flEndTime", "m_flRemapBias"]
                .iter()
                .all(|key| item.get(key).is_none());
            let output = field(item, "m_nFieldOutput", source::Field::POSITION)?;
            let method = method(item)?;
            // A position is placed about a point, and a rate has no step to act over at birth.
            if !plain || output == source::Field::POSITION || method == SetMethod::RampCurrent {
                return None;
            }
            let source = match field(item, "m_nFieldInput", source::Field::CREATION_TIME)? {
                source::Field::CREATION_TIME => ScalarSource::CreationTime,
                field => ScalarSource::Attribute {
                    field: attributes::scalar_field(field)?,
                    initial: false,
                },
            };
            Initializer::SetVector {
                field: attributes::vector_field(output)?,
                method,
                input: VectorInput::Interpolated {
                    input: ScalarInput {
                        source,
                        mapping: ScalarMapping::Direct,
                    },
                    range: ends(item, "m_flInput", 1.)?,
                    output: [
                        vector(item, "m_vecOutputMin", Vec3::ZERO)?,
                        vector(item, "m_vecOutputMax", Vec3::ONE)?,
                    ],
                    clamped: true,
                },
                write_previous: false,
            }
        }
        _ => return None,
    })
}

/// The place of a mesh group in its model. Authors name them so in models of one body group alone,
/// whose choices (`default_@3`) are the mesh groups in order.
fn mesh_group(name: &Value) -> Option<u32> {
    name.as_str()?.rsplit_once("_@")?.1.parse().ok()
}

fn force(name: &str, item: &Value) -> Option<Force> {
    Some(match name {
        "C_OP_TurbulenceForce" => {
            let mut octaves = [(0., Vec3::ZERO); 4];
            for (index, octave) in octaves.iter_mut().enumerate() {
                let scale = literal(
                    item,
                    &format!("m_flNoiseCoordScale{index}"),
                    if index == 0 { 1. } else { 0. },
                )?;
                let amount = vector(
                    item,
                    &format!("m_vecNoiseAmount{index}"),
                    Vec3::splat(1. / (1u32 << index) as f32),
                )?;
                *octave = (scale, amount);
            }
            Force::Turbulence { octaves }
        }
        "C_OP_TimeVaryingForce" => Force::Varying {
            window: [
                literal(item, "m_flStartLerpTime", 0.)?,
                literal(item, "m_flEndLerpTime", 1.)?,
            ],
            start: vector(item, "m_StartingForce", Vec3::ZERO)?,
            end: vector(item, "m_EndingForce", Vec3::ZERO)?,
        },
        _ => return None,
    })
}
