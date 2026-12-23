//! Keep values the format reader would otherwise reduce to a class name.
//! Normalization is confined to the cook. Runtime instructions never see KV3.

use super::{Operator, PreEmission, attributes};
use crate::{
    CpIndex, Force, Initializer, ModelAnimation, ModelParts, Pick, RendererExtras, ScalarInput,
    ScalarMapping, ScalarSource, SequenceOrder, SetMethod, TimeRange, Vec3, VectorInput,
    VisibilityInputs, geometry::Path,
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
    pub(super) parent_bursts: BTreeMap<usize, (u32, f32)>,
    pub(super) initializers: BTreeMap<usize, Initializer>,
    pub(super) forces: BTreeMap<usize, Force>,
    pub(super) operators: BTreeMap<usize, Operator>,
    pub(super) ground_orientations: BTreeMap<usize, (CpIndex, CpIndex)>,
    pub(super) shakes: BTreeMap<usize, crate::ScreenShake>,
    pub(super) renderer_extras: BTreeMap<usize, RendererExtras>,
    pub(super) sequence_switches: BTreeMap<usize, SequenceSwitch>,
    /// The second sequence number of a particle no function gives one.
    pub(super) second_sequence: u32,
}

/// The sequences of the model a system draws that become others some seconds after a particle is
/// born, by their names.
#[derive(Clone, Debug)]
pub(super) struct SequenceSwitch {
    pub(super) after: f32,
    pub(super) from: Vec<String>,
    pub(super) into: Vec<String>,
    pub(super) secondary: bool,
}

impl From<source::System> for Decoded {
    fn from(system: source::System) -> Self {
        Self {
            system,
            pre: BTreeMap::new(),
            parent_bursts: BTreeMap::new(),
            initializers: BTreeMap::new(),
            forces: BTreeMap::new(),
            operators: BTreeMap::new(),
            ground_orientations: BTreeMap::new(),
            shakes: BTreeMap::new(),
            renderer_extras: BTreeMap::new(),
            sequence_switches: BTreeMap::new(),
            second_sequence: 0,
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
        for key in ["m_PreEmissionOperators", "m_Operators"] {
            normalize_groups(&mut document, key)?;
        }
        normalize_operators(&mut document);
        normalize_textures(&mut document);
        let mut decoded = Self::from(source::System::from_document(&document)?);
        let second_sequence = number(&document.root, "m_nConstantSequenceNumber1");
        decoded.second_sequence = second_sequence.map_or(0, |number| number.max(0.) as u32);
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
        for (ordinal, (stage, item)) in decoded
            .system
            .pre_emission
            .iter()
            .zip(raw("m_PreEmissionOperators"))
            .enumerate()
        {
            if let source::PreEmission::Unsupported(name) = &stage.class {
                if name == "C_OP_SetControlPointRotation"
                    && let Some(op) = rotation(item)
                {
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
            if let source::Emitter::Unsupported(name) = &stage.class
                && name == "C_OP_InstantaneousEmitter"
                && number(item, "m_flInitFromKilledParentParticles") == Some(1.)
                && item.get("m_nMaxEmittedPerFrame").is_none()
                && let Some(count) = literal_input(item, "m_nParticlesToEmit", 100.)
                && (0.0..=u32::MAX as f32).contains(&count)
                && count.fract() == 0.
                && let Some(start) = literal_input(item, "m_flStartTime", 0.)
            {
                decoded.parent_bursts.insert(ordinal, (count as u32, start));
            }
        }
        for (ordinal, (stage, item)) in decoded
            .system
            .initializers
            .iter()
            .zip(raw("m_Initializers"))
            .enumerate()
        {
            if let source::Initializer::Unsupported(name) = &stage.class
                && let Some(init) = initializer(name, item)
            {
                decoded.initializers.insert(ordinal, init);
            }
            if includes_water(item)
                && let Some(Initializer::Ground(mut ground)) =
                    attributes::initializer(&stage.class, false)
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
                && let Some(f) = force(name, item)
            {
                decoded.forces.insert(ordinal, f);
            }
        }
        for (ordinal, (stage, item)) in decoded
            .system
            .operators
            .iter()
            .zip(raw("m_Operators"))
            .enumerate()
        {
            if let source::Operator::Unsupported(name) = &stage.class {
                if name == "C_OP_SetCPOrientationToGroundNormal"
                    && let Some((input, output)) = ground_normal_cps(item)
                {
                    decoded.ground_orientations.insert(ordinal, (input, output));
                } else if name == "C_OP_RemapNamedModelSequenceOnceTimed"
                    && let Some(switch) = sequence_switch(item)
                {
                    decoded.sequence_switches.insert(ordinal, switch);
                } else if let Some(op) = operator(name, item) {
                    decoded.operators.insert(ordinal, op);
                }
            }
            if includes_water(item)
                && let Some(Operator::Ground(mut ground)) =
                    attributes::operator(&stage.class, false)
            {
                ground.stops_at_water = true;
                decoded.operators.insert(ordinal, Operator::Ground(ground));
            }
        }
        for (ordinal, (stage, item)) in decoded
            .system
            .renderers
            .iter()
            .zip(raw("m_Renderers"))
            .enumerate()
        {
            decoded.renderer_extras.insert(ordinal, extras(item));
            if let source::Renderer::Unsupported(name) = &stage.class
                && name == "C_OP_RenderScreenShake"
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
            }
        }
        Ok(decoded)
    }
}

/// Whether what it puts on the ground lies on the water where there is some. It does not unless
/// told to.
fn includes_water(item: &Value) -> bool {
    item.get("m_bIncludeWater").and_then(Value::as_bool) == Some(true)
}

fn extras(item: &Value) -> RendererExtras {
    let flag = |key: &str| item.get(key).and_then(Value::as_bool).unwrap_or(false);
    let scale = |key: &str| literal_vector(item, key).unwrap_or(Vec3::ONE);
    RendererExtras {
        closed_loop: flag("m_bClosedLoop"),
        bloom_only: flag("m_bOnlyRenderInEffectsBloomPass"),
        head_color: scale("m_vecHeadColorScale"),
        tail_color: scale("m_vecTailColorScale"),
        parts: model_parts(item),
        animation: flag("m_bAnimated").then(|| animation(item)).flatten(),
        visibility: visibility(item),
    }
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
        source::Field::SECOND_SEQUENCE_NUMBER => Pick::SecondSequence,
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

/// None unless a control point is named, which is off by default.
fn visibility(item: &Value) -> Option<VisibilityInputs> {
    let inputs = item.get("VisibilityInputs")?;
    let point = inputs.get("m_nCPin").and_then(Value::as_i64)?;
    let value = |key: &str, default: f32| number(inputs, key).unwrap_or(default);
    Some(VisibilityInputs {
        point: usize::try_from(point).ok().and_then(CpIndex::new)?,
        radius: value("m_flProxyRadius", 1.0),
        bias: value("m_flCameraBias", 0.0),
        share: [value("m_flInputMin", 0.0), value("m_flInputMax", 1.0)],
        alpha: [
            value("m_flAlphaScaleMin", 0.0),
            value("m_flAlphaScaleMax", 1.0),
        ],
        size: [
            value("m_flRadiusScaleMin", 1.0),
            value("m_flRadiusScaleMax", 1.0),
        ],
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

/// Leaves only the operators that have something to do, in functions the reader knows. A restart
/// that is due once its system has stopped never comes. A blend of two vectors is the first one
/// set, and the second set the blend's share of the way over it.
fn normalize_operators(document: &mut Document) {
    let class = |item: &Value| {
        item.get("_class")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let Value::Object(root) = &mut document.root else {
        return;
    };
    let list = |key: &str| root.get(key).and_then(Value::as_array).unwrap_or_default();
    let stop = list("m_PreEmissionOperators")
        .iter()
        .filter(|item| class(item).as_deref() == Some("C_OP_StopAfterCPDuration"))
        .filter(|item| {
            item.as_object()
                .is_some_and(|keys| keys.iter().all(is_untimed))
        })
        .find_map(|item| literal_input(item, "m_flDuration", 1.));
    let mut operators = Vec::new();
    for item in list("m_Operators") {
        match class(item).as_deref() {
            Some("C_OP_RestartAfterDuration")
                if stop.is_some_and(|stop| {
                    item.get("m_nCP").is_none()
                        && number(item, "m_flDurationMin").is_some_and(|due| due >= stop)
                }) => {}
            Some("C_OP_SetVectorAttributeToVectorExpression") => {
                operators.extend(blend(item).map_or_else(|| vec![item.clone()], Vec::from));
            }
            _ => operators.push(item.clone()),
        }
    }
    root.insert("m_Operators", Value::Array(operators));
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

fn number(item: &Value, key: &str) -> Option<f32> {
    let n = item.get(key)?.as_f64()? as f32;
    n.is_finite().then_some(n)
}

fn literal_input(item: &Value, key: &str, default: f32) -> Option<f32> {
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

fn literal(item: &Value, key: &str, absent: f32) -> Option<f32> {
    if item.get(key).is_some() {
        number(item, key)
    } else {
        Some(absent)
    }
}

fn vector(item: &Value, key: &str, absent: Vec3) -> Option<Vec3> {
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
fn color(item: &Value, key: &str) -> Option<Vec3> {
    let [r, g, b, ..] = item.get(key)?.as_array()? else {
        return None;
    };
    let channel = |v: &Value| v.as_f64().map(|v| (v / 255.) as f32);
    Some(Vec3::new(channel(r)?, channel(g)?, channel(b)?))
}

fn point(item: &Value, key: &str, default: usize) -> Option<CpIndex> {
    CpIndex::new(match item.get(key) {
        Some(index) => index.as_usize()?,
        None => default,
    })
}

fn field(item: &Value, key: &str, default: source::Field) -> Option<source::Field> {
    match item.get(key) {
        Some(value) => source::Field::from_id(value.as_i64()?),
        None => Some(default),
    }
}

fn method(item: &Value) -> Option<SetMethod> {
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

fn rotation(item: &Value) -> Option<PreEmission> {
    Some(PreEmission::Rotate {
        cp: point(item, "m_nCP", 0)?,
        axis: vector(item, "m_vecRotAxis", Vec3::Z)?.try_normalize()?,
        rate: number(item, "m_flRotRate")?.to_radians(),
    })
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
fn ends(item: &Value, stem: &str, high: f32) -> Option<[f32; 2]> {
    Some([
        literal(item, &format!("{stem}Min"), 0.)?,
        literal(item, &format!("{stem}Max"), high)?,
    ])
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
                source: ScalarSource::Attribute {
                    field: scalar("m_nFieldInput", source::Field::ALPHA)?,
                    initial: false,
                },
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

/// None for one that counts in lifetimes, reads another field than it writes or names another model
/// than its system draws.
fn sequence_switch(item: &Value) -> Option<SequenceSwitch> {
    let flag = |key: &str| item.get(key).and_then(Value::as_bool) == Some(true);
    let names = |key: &str| -> Option<Vec<String>> {
        let names = item.get(key)?.as_array()?.iter();
        names.map(|name| Some(name.as_str()?.to_owned())).collect()
    };
    let read = field(item, "m_nFieldInput", source::Field::SEQUENCE_NUMBER)?;
    let written = field(item, "m_nFieldOutput", source::Field::POSITION)?;
    let secondary = written == source::Field::SECOND_SEQUENCE_NUMBER;
    let (from, into) = (names("m_inNames")?, names("m_outNames")?);
    let plain = !flag("m_bProportional") && flag("m_bModelFromRenderer");
    let known = (secondary || written == source::Field::SEQUENCE_NUMBER) && read == written;
    (plain && known && from.len() == into.len()).then_some(SequenceSwitch {
        after: literal(item, "m_flRemapTime", 0.)?,
        from,
        into,
        secondary,
    })
}

fn initializer(name: &str, item: &Value) -> Option<Initializer> {
    Some(match name {
        "C_INIT_CreateAlongPath" => {
            let params = item.get("m_PathParams")?;
            let mid = params
                .get("m_nMidControlPointNumber")
                .map_or(Some(-1), Value::as_i64)?;
            let path = Path {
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
                bulge_control: u8::try_from(
                    params
                        .get("m_nBulgeControl")
                        .map_or(Some(0), Value::as_usize)?,
                )
                .ok()?
                .min(2),
            };
            Initializer::AlongPath {
                path,
                spread: literal(item, "m_fMaxDistance", 0.)?.max(0.),
            }
        }
        "C_INIT_CreatePhyllotaxis" => {
            // A scale from a point, a radius with an end of its own and the bends are not read.
            let plain = item.as_object()?.iter().all(|(key, _)| {
                matches!(
                    key,
                    "_class"
                        | "m_nControlPointNumber"
                        | "m_fRadCentCore"
                        | "m_fRadPerPoint"
                        | "m_fpointAngle"
                        | "m_fsizeOverall"
                        | "m_fMinRad"
                )
            });
            if !plain {
                return None;
            }
            Initializer::Phyllotaxis {
                cp: point(item, "m_nControlPointNumber", 0)?,
                core: literal(item, "m_fRadCentCore", 0.)?,
                size: literal(item, "m_fsizeOverall", 60.)?.abs(),
                turn: literal(item, "m_fpointAngle", 137.508)?.to_radians(),
                smallest: literal(item, "m_fMinRad", 0.25)?,
                growth: literal(item, "m_fRadPerPoint", 1.)?.abs(),
            }
        }
        "C_INIT_RemapQAnglesToRotation" => Initializer::PointAngles(point(item, "m_nCP", 0)?),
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
                secondary: false,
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
        "C_INIT_CreateSpiralSphere" => {
            let control = item.get("m_nOverrideCP").map_or(Some(-1), Value::as_i64)?;
            let radius_cp = if control == -1 {
                None
            } else {
                Some(CpIndex::new(usize::try_from(control).ok()?)?)
            };
            let density = item.get("m_nDensity").map_or(Some(1), Value::as_usize)?;
            Initializer::SpiralSphere {
                origin: point(item, "m_nControlPointNumber", 0)?,
                radius_cp,
                radius: literal(item, "m_flInitialRadius", 1.)?,
                density: u32::try_from(density).ok()?.max(1),
                speed: [
                    literal(item, "m_flInitialSpeedMin", 0.)?,
                    literal(item, "m_flInitialSpeedMax", 0.)?,
                ],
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
