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
        sample_scene_monotone(&self.0, seconds, |control, value, weight| {
            apply(Flex {
                channel: Channel::Expression,
                controller: token(control),
                value_millionths: millionths(value),
                weight_millionths: millionths(weight),
            });
        });
    }
}

/// Evaluate a VCD facial expression scene using Fritsch-Carlson monotone cubic Hermite (PCHIP)
/// interpolation so rapid 30 fps blinks adjacent to multi-second flat holds never overshoot into
/// unnatural eyelid/flex extremes.
fn sample_scene_monotone(
    scene: &heatel::face::Scene,
    mut time: f32,
    mut apply: impl FnMut(&str, f32, f32),
) {
    if let Some((start, end)) = scene.looping
        && time >= end
        && end > start
    {
        time = start + (time - end).rem_euclid(end - start);
    }
    for event in &scene.events {
        if !(event.start..=event.end).contains(&time) {
            continue;
        }
        let position = time - event.start;
        let blend = ramp_weight(&event.ramp, position);
        for track in &event.tracks {
            if let Some(value) = track_value_monotone(&track.samples, position) {
                apply(
                    &track.name,
                    track.min + value.clamp(0.0, 1.0) * (track.max - track.min),
                    blend,
                );
            }
        }
    }
}

fn ramp_weight(keys: &[RampKey], time: f32) -> f32 {
    let upper = keys.partition_point(|key| key.x <= time);
    let previous = upper.checked_sub(1).and_then(|index| keys.get(index));
    let weight = match (previous, keys.get(upper)) {
        (Some(a), Some(b)) => {
            let span = b.x - a.x;
            if span <= 0.0 {
                a.y
            } else {
                cubic_hermite(
                    a.y,
                    b.y,
                    a.slope_out * span,
                    b.slope_in * span,
                    (time - a.x) / span,
                )
            }
        }
        (Some(a), None) | (None, Some(a)) => a.y,
        (None, None) => 1.0,
    };
    weight.clamp(0.0, 1.0)
}

/// Monotone piecewise cubic Hermite (PCHIP) evaluation for non-uniformly spaced VCD keys.
/// Guarantees zero overshoot on flat holds and local extrema while keeping C1 smooth ramps/blinks.
fn track_value_monotone(keys: &[(f32, f32)], time: f32) -> Option<f32> {
    if keys.is_empty() {
        return None;
    }
    let upper = keys.partition_point(|&(at, _)| at <= time);
    if upper == 0 {
        return Some(keys[0].1);
    }
    if upper >= keys.len() {
        return Some(keys[keys.len() - 1].1);
    }
    let i = upper - 1;
    let (x0, y0) = keys[i];
    let (x1, y1) = keys[upper];
    let h = x1 - x0;
    if h <= 0.0 || y0 == y1 {
        return Some(y0);
    }
    let secant = (y1 - y0) / h;

    let slope_at = |idx: usize| -> f32 {
        let prev_sec = if idx > 0 {
            let (xp, yp) = keys[idx - 1];
            let hp = keys[idx].0 - xp;
            (hp > 0.0).then_some((hp, (keys[idx].1 - yp) / hp))
        } else {
            None
        };
        let next_sec = if idx + 1 < keys.len() {
            let (xn, yn) = keys[idx + 1];
            let hn = xn - keys[idx].0;
            (hn > 0.0).then_some((hn, (yn - keys[idx].1) / hn))
        } else {
            None
        };
        match (prev_sec, next_sec) {
            (Some((h0, d0)), Some((h1, d1))) => {
                if d0 * d1 <= 0.0 {
                    0.0
                } else {
                    let w1 = 2.0 * h1 + h0;
                    let w2 = h1 + 2.0 * h0;
                    (w1 + w2) / (w1 / d0 + w2 / d1)
                }
            }
            (None, Some((_, d))) | (Some((_, d)), None) => d,
            (None, None) => 0.0,
        }
    };

    let m0 = slope_at(i);
    let m1 = slope_at(upper);
    // Guarantee Fritsch-Carlson monotonicity condition even at endpoints: |m/secant| <= 3.
    let clamp_slope = |m: f32| {
        if m * secant <= 0.0 {
            0.0
        } else if m.abs() > 3.0 * secant.abs() {
            3.0 * secant
        } else {
            m
        }
    };
    let outgoing = clamp_slope(m0) * h;
    let incoming = clamp_slope(m1) * h;
    let u = ((time - x0) / h).clamp(0.0, 1.0);
    let value = cubic_hermite(y0, y1, outgoing, incoming, u);
    Some(value.clamp(y0.min(y1), y0.max(y1)))
}

fn cubic_hermite(a: f32, b: f32, outgoing: f32, incoming: f32, u: f32) -> f32 {
    let u2 = u * u;
    let u3 = u2 * u;
    a + (b - a) * (3.0 * u2 - 2.0 * u3) + outgoing * (u3 - 2.0 * u2 + u) + incoming * (u3 - u2)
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
/// The height at `x` of a ramp that is 1 between `b` and `c` and 0 outside `a` and `d`.
fn ramp(corners: [Value; 4], x: Value) -> Value {
    let ([a, b, c, d], x) = (corners.map(i64::from), i64::from(x));
    if x <= a || x >= d {
        0
    } else if x < b {
        narrow(((x - a) << 16) / (b - a))
    } else if x > c {
        narrow(((d - x) << 16) / (d - c))
    } else {
        1 << 16
    }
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
    NWay(usize),
}
struct Rule {
    target: usize,
    ops: Vec<Instruction>,
}

/// Compiled once per mesh. Weights preserve MRPH description order for the renderer.
pub struct FaceRig {
    controllers: Vec<Controller>,
    indices: BTreeMap<u32, usize>,
    /// Stereo controller pairs (`left_<name>` + `right_<name>`) keyed by `token("<name>")`
    /// when a model exposes split stereo controllers instead of a single mono controller.
    stereo_pairs: BTreeMap<u32, [usize; 2]>,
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
        let mut stereo_pairs = BTreeMap::new();
        for (idx, c) in flex.controllers.iter().enumerate() {
            if let Some(stem) = c.name.strip_prefix("left_") {
                let right_name = format!("right_{stem}");
                let stem_tok = token(stem);
                if !indices.contains_key(&stem_tok)
                    && let Some(&right_idx) = indices.get(&token(&right_name))
                {
                    stereo_pairs.insert(stem_tok, [idx, right_idx]);
                }
            }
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
            stereo_pairs,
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
                Op::NWay(i) if i < flex.controllers.len() => I::NWay(i),
                Op::Fetch1(_) | Op::Fetch2(_) | Op::NWay(_) => {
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
                I::NWay(_) if top >= 5 => top - 4,
                I::NWay(_) => return Err(DecodeError::InvalidFormat("flex stack underflow")),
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
                I::NWay(i) => {
                    n -= 5;
                    let [a, b, c, d, at] = [0, 1, 2, 3, 4].map(|k| stack[n + k]);
                    let chosen = usize::try_from(at >> 16).ok().and_then(|at| values.get(at));
                    mul(ramp([a, b, c, d], chosen.map_or(0, |v| v.0)), values[i].0)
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
            let value = convert(input.value_millionths);
            let weight = convert(input.weight_millionths);
            let apply_one = |values: &mut [PoseValue], i: usize| {
                let ctrl = &self.rig.controllers[i];
                let old = values[i].0;
                values[i].0 = match input.channel {
                    Channel::Expression => blend(old, value, weight.clamp(0, ONE)),
                    Channel::Viseme => old.saturating_add(mul(value, weight)),
                    Channel::Morph => old.saturating_add(mul(
                        blend(ctrl.low, ctrl.high, value.clamp(0, ONE)),
                        weight,
                    )),
                };
            };
            if let Some(&i) = self.rig.indices.get(&input.controller) {
                apply_one(&mut self.values, i);
            } else if let Some(&[left, right]) = self.rig.stereo_pairs.get(&input.controller) {
                apply_one(&mut self.values, left);
                apply_one(&mut self.values, right);
            }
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

    #[test]
    fn rapid_blink_adjacent_to_flat_hold_never_overshoots_eyelids() {
        // Mirrors Dota 7029 hero idle VCDs (e.g. Marci & Bex): 30fps blink keys between
        // multi-second neutral holds on a [-1, 1] eyeClosedAndLidRaiser track (0.5 == neutral 0.0).
        let keys = [
            [0.0, 0.5],
            [2.0, 0.5],
            [2.033, 0.45],
            [2.067, 0.0],
            [2.133, 0.0],
            [2.167, 0.45],
            [2.200, 0.5],
            [6.0, 0.5],
        ];
        let lids = SceneControl {
            name: "eyeClosedAndLidRaiser",
            range: [-1.0, 1.0],
            keys: &keys,
        };
        let idle = SceneMove {
            span: [0.0, 6.0],
            ramp: &[],
            controls: [lids],
        };
        let scene = Scene::new(Some([0.0, 6.0]), [idle]).expect("scene");
        for step in 0..=600 {
            let t = step as f32 * 0.01;
            let mut val = 0i64;
            scene.play(t, &mut |flex| {
                val = flex.value_millionths;
            });
            // Never exceeds neutral 0.0 (upperLidRaiser == 0%) anywhere in the loop!
            assert!(
                val <= 0,
                "eyelid overshot neutral at t={t:.2}s: value_millionths={val}"
            );
            assert!(
                val >= -1_000_000,
                "eyelid below closed bound at t={t:.2}s: value_millionths={val}"
            );
            if t <= 2.0 || t >= 2.2 {
                assert_eq!(val, 0, "flat hold must stay exactly neutral at t={t:.2}s");
            }
        }
        // Mid-blink must still close fully.
        let mut mid = 0i64;
        scene.play(2.10, &mut |flex| mid = flex.value_millionths);
        assert_eq!(mid, -1_000_000);
    }

    #[test]
    fn long_flat_smile_hold_next_to_brief_dip_stays_exact_without_overshoot() {
        // Mirrors Bex's idle VCD `lipCornerPuller` hold `[0.0, 9.067]` next to a 30fps dip.
        let keys = [
            [0.0, 0.6487],
            [9.066_667, 0.6487],
            [9.1, 0.6424],
            [9.266_667, 0.5634],
            [9.466_667, 0.6487],
            [10.166_667, 0.6487],
        ];
        let smile = SceneControl {
            name: "lipCornerPuller",
            range: [0.0, 1.0],
            keys: &keys,
        };
        let idle = SceneMove {
            span: [0.0, 10.166_667],
            ramp: &[],
            controls: [smile],
        };
        let scene = Scene::new(Some([0.0, 10.166_667]), [idle]).expect("scene");
        let expected = (f64::from(0.6487_f32) * 1e6) as i64;
        for step in 0..=906 {
            let t = step as f32 * 0.01;
            let mut val = 0i64;
            scene.play(t, &mut |flex| val = flex.value_millionths);
            assert_eq!(
                val, expected,
                "flat smile hold must stay at authored 0.6487 at t={t:.2}s"
            );
        }
    }

    #[test]
    fn stereo_vcd_tracks_drive_left_and_right_model_controllers() {
        let rules = Rules {
            controllers: vec![
                heatel::face::Controller {
                    name: "left_squint_stereo".into(),
                    min: 0.0,
                    max: 1.0,
                },
                heatel::face::Controller {
                    name: "right_squint_stereo".into(),
                    min: 0.0,
                    max: 1.0,
                },
            ],
            descs: vec!["left_squint".into(), "right_squint".into()],
            rules: vec![(0, vec![Op::Fetch1(0)]), (1, vec![Op::Fetch1(1)])],
        };
        let rig = FaceRig::compile(&rules).expect("compile stereo rig");
        let mut pose = FacePose::new(&rig);
        pose.sample(None, |apply| {
            apply(Flex {
                controller: token("squint_stereo"),
                channel: Channel::Expression,
                value_millionths: 400_000,
                weight_millionths: 1_000_000,
            });
        })
        .expect("sample");
        let left = pose.controller("left_squint_stereo").unwrap().0;
        let right = pose.controller("right_squint_stereo").unwrap().0;
        assert_eq!(left, right);
        assert!((left - ((400_000_i64 * 65536 / 1_000_000) as i32)).abs() <= 2);
    }
}
