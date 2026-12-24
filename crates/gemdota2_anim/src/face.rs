//! Route the ordered audio flex stream to a model's MRPH controllers and targets.
//! Audio owns speech timing and the mapping from phonemes to controls.
use crate::{
    AnimState, BoneMask, ClipId, Cycle, DecodeError, Layer, PoseInputs, PoseValue, SequenceGraph,
    Slot, Source, Weight,
};
use heatel::{
    Resource,
    face::{Flex as Rules, FlexEvent, FlexTrack, MorphSet, Op, RampKey},
    sound::token,
};
use std::collections::BTreeMap;

/// Model-neutral adapter for the audio lane's Flex. Tokens use Source string hashing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flex {
    pub controller: u32,
    pub channel: Channel,
    pub value_millionths: i64,
    pub weight_millionths: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// Absolute controller value, blended over the preceding expression.
    Expression,
    /// Additive controller change in model units.
    Viseme,
    /// Additive contribution normalized to the controller's own range.
    Morph,
}

/// What a face does by itself: moves of its controls, over and over if it says so.
#[derive(Clone, Debug)]
pub struct Scene(heatel::face::Scene);

/// What some controls do for a while of a [`Scene`].
#[derive(Clone, Copy, Debug)]
pub struct SceneMove<'a, C> {
    /// Its start and end in seconds.
    pub span: [f32; 2],
    /// Its strength over that time: the time, the value, and the slopes before and after.
    pub ramp: &'a [[f32; 4]],
    pub controls: C,
}

/// How one control moves.
#[derive(Clone, Copy, Debug)]
pub struct SceneControl<'a> {
    pub name: &'a str,
    pub range: [f32; 2],
    /// Times and values.
    pub keys: &'a [[f32; 2]],
}

impl Scene {
    /// None if any number of it is none.
    #[must_use]
    pub fn new<'a, C: IntoIterator<Item = SceneControl<'a>>>(
        looping: Option<[f32; 2]>,
        moves: impl IntoIterator<Item = SceneMove<'a, C>>,
    ) -> Option<Self> {
        let is_whole = |numbers: &[f32]| numbers.iter().all(|number| number.is_finite());
        let mut events = Vec::new();
        for part in moves {
            let mut tracks = Vec::new();
            for control in part.controls {
                if !is_whole(&control.range) || !is_whole(control.keys.as_flattened()) {
                    return None;
                }
                tracks.push(FlexTrack {
                    name: control.name.to_owned(),
                    min: control.range[0],
                    max: control.range[1],
                    samples: control
                        .keys
                        .iter()
                        .map(|&[at, value]| (at, value))
                        .collect(),
                });
            }
            if !is_whole(&part.span) || !is_whole(part.ramp.as_flattened()) {
                return None;
            }
            let key = |&[x, y, slope_in, slope_out]: &[f32; 4]| RampKey {
                x,
                y,
                slope_in,
                slope_out,
            };
            events.push(FlexEvent {
                start: part.span[0],
                end: part.span[1],
                ramp: part.ramp.iter().map(key).collect(),
                tracks,
            });
        }
        let looping = match looping {
            Some(turn) if !is_whole(&turn) => return None,
            Some([from, to]) => Some((from, to)),
            None => None,
        };
        Some(Self(heatel::face::Scene { looping, events }))
    }

    /// What it asks of each control so many seconds after it began.
    pub fn play(&self, seconds: f32, apply: &mut dyn FnMut(Flex)) {
        let millionths = |number: f32| (f64::from(number) * 1e6) as i64;
        self.0.sample_flex(seconds, |control, value, weight| {
            apply(Flex {
                channel: Channel::Expression,
                controller: token(control),
                value_millionths: millionths(value),
                weight_millionths: millionths(weight),
            });
        });
    }
}

const ONE: i32 = 1 << 16;
fn convert(millionths: i64) -> Value {
    let value = i128::from(millionths) * 65536;
    ((value + value.signum() * 500_000) / 1_000_000)
        .clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as Value
}
type Value = i32;

fn fixed(v: f32) -> Result<Value, DecodeError> {
    Ok(PoseValue::import(v)?.0)
}
fn narrow(v: i64) -> Value {
    v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as Value
}
fn mul(a: Value, b: Value) -> Value {
    narrow((i64::from(a) * i64::from(b)) >> 16)
}
fn blend(a: Value, b: Value, t: Value) -> Value {
    narrow(i64::from(a) + (((i64::from(b) - i64::from(a)) * i64::from(t)) >> 16))
}

struct Controller {
    low: Value,
    high: Value,
}
enum Instruction {
    Number(Value),
    Controller(usize),
    Target(usize),
    Neg,
    Add,
    Sub,
    Mul,
    Div,
    Min,
    Max,
}
struct Rule {
    target: usize,
    ops: Vec<Instruction>,
}

/// Compiled once per mesh. Weights preserve MRPH description order for the renderer.
pub struct FaceRig {
    controllers: Vec<Controller>,
    indices: BTreeMap<u32, usize>,
    descriptions: Vec<String>,
    rules: Vec<Rule>,

    depth: usize,
}

impl FaceRig {
    /// First embedded MRPH. For a model with separate face parts use compile per mesh.
    pub fn read(resource: &Resource) -> Result<Option<Self>, DecodeError> {
        let Some(doc) = resource
            .kv3(b"MRPH")
            .transpose()
            .map_err(|e| DecodeError::Resource(e.to_string()))?
        else {
            return Ok(None);
        };
        let set =
            MorphSet::read(&doc.root, "").map_err(|e| DecodeError::Resource(e.to_string()))?;
        let authored = doc
            .root
            .get("m_FlexRules")
            .and_then(heatel::kv3::Value::as_array)
            .unwrap_or_default();
        if set.flex.rules.len() != authored.len() {
            return Err(DecodeError::InvalidFormat(
                "unsupported model flex operation",
            ));
        }
        Self::compile(&set.flex).map(Some)
    }

    pub fn compile(flex: &Rules) -> Result<Self, DecodeError> {
        if flex.controllers.len() > 256 || flex.descs.len() > 512 || flex.rules.len() > 512 {
            return Err(DecodeError::BudgetExceeded(
                "facial table exceeds import limit",
            ));
        }
        let mut controllers = Vec::new();
        let mut indices = BTreeMap::new();
        for c in &flex.controllers {
            if c.min > c.max || indices.insert(token(&c.name), controllers.len()).is_some() {
                return Err(DecodeError::InvalidValue(format!(
                    "invalid or duplicate controller {}",
                    c.name
                )));
            }
            controllers.push(Controller {
                low: fixed(c.min)?,
                high: fixed(c.max)?,
            });
        }
        let mut depth = 0;
        let rules = flex
            .rules
            .iter()
            .map(|(target, ops)| Rule::compile(*target, ops, flex, &mut depth))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            controllers,
            indices,
            descriptions: flex.descs.clone(),
            rules,

            depth,
        })
    }

    pub fn descriptions(&self) -> &[String] {
        &self.descriptions
    }

    /// Where the animations that play in `state` hold each controller.
    #[must_use]
    pub fn animated(&self, state: AnimState<'_>) -> Vec<PoseValue> {
        let mut controls = vec![PoseValue(0); self.controllers.len()];
        let evaluation = Expression {
            rig: self,
            graph: state.graph(),
            pose: state.drivers(),
        };
        for slot in Slot::all() {
            let mut arms = Vec::new();
            let mut total = 0;
            for layer in state.layers(slot) {
                let mut arm = controls.clone();
                let whole = Source::Sequence(layer.sequence);
                evaluation.apply(whole, layer.cycle, Weight::ONE, &mut arm);
                total += u64::from(layer.weight.bits());
                arms.push((arm, layer.weight));
            }
            // As for bones: what fades into something else is blended with it over what is below.
            let mut mixed = 0;
            let mut above = controls.clone();
            for (arm, weight) in arms {
                mixed += u64::from(weight.bits());
                mix(
                    &mut above,
                    &arm,
                    Weight::ratio(u64::from(weight.bits()), mixed),
                );
            }
            let whole = Weight::from_bits(total as u32).unwrap_or(Weight::ONE);
            mix(&mut controls, &above, whole);
        }
        controls
    }
}

/// Moves `under` towards `over` by a weight.
fn mix(under: &mut [PoseValue], over: &[PoseValue], weight: Weight) {
    let weight = weight.bits() as Value;
    for (value, &to) in under.iter_mut().zip(over) {
        value.0 = blend(value.0, to.0, weight);
    }
}

/// What the tracks of animations do to the controllers of a face, layer upon layer as
/// [`PoseSampler`](crate::PoseSampler) lays them for bones.
struct Expression<'a> {
    rig: &'a FaceRig,
    graph: &'a SequenceGraph,
    pose: &'a PoseInputs,
}

impl Expression<'_> {
    /// The import has checked that no sequence contains itself.
    fn apply(&self, target: Source, cycle: Cycle, weight: Weight, output: &mut [PoseValue]) {
        if weight == Weight::ZERO {
            return;
        }
        let id = match target {
            Source::Clip(id) => return self.clip(id, cycle, weight, output),
            Source::Sequence(id) => id,
        };
        let Some(sequence) = self.graph.sequence(id) else {
            return;
        };
        let is_delta = sequence.flags.delta;
        let base = if sequence.bind_pose || is_delta {
            vec![PoseValue(0); output.len()]
        } else {
            output.to_vec()
        };
        let mut composed = base.clone();
        let mut total = 0;
        for sample in sequence.grid.samples(self.pose) {
            total += u64::from(sample.weight.bits());
            let share = Weight::ratio(u64::from(sample.weight.bits()), total);
            let mut child = base.clone();
            self.apply(sample.source, cycle, Weight::ONE, &mut child);
            mix(&mut composed, &child, share);
        }
        for layer in sequence.layers.iter().filter(|layer| layer.local) {
            self.layer(layer, cycle, Weight::ONE, &mut composed);
        }
        let mask = sequence.mask.and_then(|id| self.graph.mask(id));
        let weights = mask.map(|mask| self.masked(mask));
        for (index, (value, &to)) in output.iter_mut().zip(&composed).enumerate() {
            let share = weights.as_ref().map_or(Weight::ONE, |own| own[index]);
            let share = weight.product(share).bits() as Value;
            value.0 = if is_delta {
                value.0.saturating_add(mul(to.0, share))
            } else {
                blend(value.0, to.0, share)
            };
        }
        for layer in sequence.layers.iter().filter(|layer| !layer.local) {
            self.layer(layer, cycle, weight, output);
        }
    }

    fn clip(&self, id: ClipId, cycle: Cycle, weight: Weight, output: &mut [PoseValue]) {
        let Some(clip) = self.graph.clip(id) else {
            return;
        };
        let adds = clip.flags.additive || clip.flags.delta;
        let at = cycle.at(clip.duration);
        let weight = weight.bits() as Value;
        for track in clip.morphs.iter().filter(|track| !track.keys.is_empty()) {
            let Some(&index) = self.rig.indices.get(&track.control) else {
                continue;
            };
            let to = track.sample(at).0;
            let value = &mut output[index].0;
            *value = if adds {
                value.saturating_add(mul(to, weight))
            } else {
                blend(*value, to, weight)
            };
        }
    }

    fn layer(&self, layer: &Layer, parent: Cycle, weight: Weight, output: &mut [PoseValue]) {
        let driver = layer.parameter.and_then(|p| self.pose.get(p));
        let (envelope, cycle) = layer.envelope.sample(parent, driver);
        self.apply(layer.target, cycle, weight.product(envelope), output);
    }

    /// How far a mask lets through what moves each controller.
    fn masked(&self, mask: &BoneMask) -> Vec<Weight> {
        let mut weights = vec![mask.default_morph; self.rig.controllers.len()];
        for (name, weight) in &mask.morphs {
            if let Some(&index) = self.rig.indices.get(&token(name)) {
                weights[index] = *weight;
            }
        }
        weights
    }
}

impl Rule {
    fn compile(
        target: usize,
        source: &[Op],
        flex: &Rules,
        depth: &mut usize,
    ) -> Result<Self, DecodeError> {
        use Instruction as I;
        if target >= flex.descs.len() || source.len() > 4096 {
            return Err(DecodeError::InvalidFormat(
                "invalid flex rule target or length",
            ));
        }
        let mut ops = Vec::with_capacity(source.len());
        let mut top = 0_usize;
        for &op in source {
            let step = match op {
                Op::Const(v) => I::Number(fixed(v)?),
                Op::Fetch1(i) if i < flex.controllers.len() => I::Controller(i),
                Op::Fetch2(i) if i < flex.descs.len() => I::Target(i),
                Op::Fetch1(_) | Op::Fetch2(_) => {
                    return Err(DecodeError::InvalidFormat("invalid flex rule input"));
                }
                Op::Neg => I::Neg,
                Op::Add => I::Add,
                Op::Sub => I::Sub,
                Op::Mul => I::Mul,
                Op::Div => I::Div,
                Op::Min => I::Min,
                Op::Max => I::Max,
            };
            top = match step {
                I::Number(_) | I::Controller(_) | I::Target(_) => top + 1,
                I::Neg if top >= 1 => top,
                _ if top >= 2 => top - 1,
                _ => return Err(DecodeError::InvalidFormat("flex stack underflow")),
            };
            *depth = (*depth).max(top);
            ops.push(step)
        }
        if top != 1 {
            return Err(DecodeError::InvalidFormat("unbalanced flex rule"));
        }
        Ok(Self { target, ops })
    }

    fn evaluate(&self, values: &[PoseValue], targets: &mut [PoseValue], stack: &mut [Value]) {
        use Instruction as I;
        let mut n = 0;
        for op in &self.ops {
            let mut binary = |f: fn(Value, Value) -> Value| {
                n -= 2;
                f(stack[n], stack[n + 1])
            };
            let value = match *op {
                I::Number(v) => v,
                I::Controller(i) => values[i].0,
                I::Target(i) => targets[i].0,
                I::Neg => {
                    n -= 1;
                    stack[n].saturating_neg()
                }
                I::Add => binary(i32::saturating_add),
                I::Sub => binary(i32::saturating_sub),
                I::Mul => binary(mul),
                I::Min => binary(i32::min),
                I::Max => binary(i32::max),
                // FLEX_OP_DIV defines zero for divisors <= 0.0001.
                I::Div => binary(|a, b| {
                    if b <= 6 {
                        0
                    } else {
                        narrow((i64::from(a) << 16) / i64::from(b))
                    }
                }),
            };
            stack[n] = value;
            n += 1;
        }
        targets[self.target] = PoseValue(stack[0]);
    }
}

/// Reusable scratch. Each call begins from the optional local animation values.
/// A missing voice (stopped, stolen, hidden or muted) contributes nothing.
pub struct FacePose<'a> {
    rig: &'a FaceRig,
    values: Vec<PoseValue>,
    weights: Vec<PoseValue>,
    stack: Vec<Value>,
}

impl<'a> FacePose<'a> {
    pub fn new(rig: &'a FaceRig) -> Self {
        Self {
            rig,
            values: vec![PoseValue(0); rig.controllers.len()],
            weights: vec![PoseValue(0); rig.descriptions.len()],
            stack: vec![0; rig.depth],
        }
    }
    pub fn controller(&self, name: &str) -> Option<PoseValue> {
        Some(self.values[*self.rig.indices.get(&token(name))?])
    }
    pub fn controllers(&self) -> &[PoseValue] {
        &self.values
    }
    pub fn weights(&self) -> &[PoseValue] {
        &self.weights
    }

    pub fn sample(
        &mut self,
        base: Option<&[PoseValue]>,
        stream: impl FnOnce(&mut dyn FnMut(Flex)),
    ) -> Result<(), &'static str> {
        if let Some(base) = base {
            if base.len() != self.values.len() {
                return Err("face controller count differs from rig");
            }
            self.values.copy_from_slice(base);
        } else {
            self.values.fill(PoseValue(0))
        }
        stream(&mut |input| {
            let Some(&i) = self.rig.indices.get(&input.controller) else {
                return;
            };
            let value = convert(input.value_millionths);
            let weight = convert(input.weight_millionths);
            let ctrl = &self.rig.controllers[i];
            let old = self.values[i].0;
            self.values[i].0 = match input.channel {
                Channel::Expression => blend(old, value, weight.clamp(0, ONE)),
                Channel::Viseme => old.saturating_add(mul(value, weight)),
                Channel::Morph => {
                    old.saturating_add(mul(blend(ctrl.low, ctrl.high, value.clamp(0, ONE)), weight))
                }
            };
        });
        for (value, ctrl) in self.values.iter_mut().zip(&self.rig.controllers) {
            value.0 = value.0.clamp(ctrl.low, ctrl.high)
        }
        self.weights.fill(PoseValue(0));
        for rule in &self.rig.rules {
            rule.evaluate(&self.values, &mut self.weights, &mut self.stack)
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lids that close for a second out of three, again and again.
    fn blinks(close: f32) -> Option<Scene> {
        let keys = [[0.0, 0.0], [0.5, close], [1.0, 0.0]];
        let lids = SceneControl {
            name: "blink",
            range: [0.0, 1.0],
            keys: &keys,
        };
        let ramp = [[0.0, 1.0, 0.0, 0.0], [1.0, 1.0, 0.0, 0.0]];
        let blink = SceneMove {
            span: [1.0, 2.0],
            ramp: &ramp,
            controls: [lids],
        };
        Scene::new(Some([0.0, 3.0]), [blink])
    }

    fn lids(scene: &Scene, seconds: f32) -> i64 {
        let mut asked = 0;
        scene.play(seconds, &mut |flex| {
            assert_eq!(flex.controller, token("blink"));
            assert_eq!(flex.channel, Channel::Expression);
            asked = flex.value_millionths * flex.weight_millionths / 1_000_000;
        });
        asked
    }

    #[test]
    fn a_scene_moves_its_controls_in_its_time_and_begins_again() {
        let scene = blinks(1.0).expect("a scene of whole numbers");
        let shut = [0.5, 1.5, 2.5, 4.5].map(|seconds| lids(&scene, seconds) > 900_000);
        assert_eq!(shut, [false, true, false, true]);
    }

    #[test]
    fn a_scene_with_a_number_that_is_none_is_refused() {
        assert!(blinks(f32::NAN).is_none());
        assert!(blinks(f32::INFINITY).is_none());
    }
}
