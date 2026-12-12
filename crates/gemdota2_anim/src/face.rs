//! Sample the same audible source cursor for a world mesh and its portrait.
//! Import-time floats become signed Q16.16 values and integral microseconds.
mod track;
use crate::PoseValue;
use heatel::{
    Resource,
    face::{Flex, MorphSet, Op, PhonemeTable},
    sound::token,
};
use std::collections::BTreeMap;
pub use track::{Expression, VoiceSample, VoiceTrack};

const ONE: i32 = 1 << 16;
type Value = i32;

fn fixed(v: f32) -> Result<Value, String> {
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
    settings: BTreeMap<u32, Vec<(usize, Value)>>,
    depth: usize,
}

impl FaceRig {
    /// First embedded MRPH. For a model with separate face parts use compile per mesh.
    pub fn read(resource: &Resource, table: &PhonemeTable) -> Result<Option<Self>, String> {
        let Some(doc) = resource
            .kv3(b"MRPH")
            .transpose()
            .map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        let set = MorphSet::read(&doc.root, "").map_err(|e| e.to_string())?;
        Self::compile(&set.flex, table).map(Some)
    }

    pub fn compile(flex: &Flex, table: &PhonemeTable) -> Result<Self, String> {
        if flex.controllers.len() > 256
            || flex.descs.len() > 512
            || flex.rules.len() > 512
            || table.keys.len() > 256
            || table.phonemes.len() > 1024
        {
            return Err("facial table exceeds import limit".into());
        }
        let mut controllers = Vec::new();
        let mut indices = BTreeMap::new();
        for c in &flex.controllers {
            if c.min > c.max || indices.insert(token(&c.name), controllers.len()).is_some() {
                return Err(format!("invalid or duplicate controller {}", c.name));
            }
            controllers.push(Controller {
                low: fixed(c.min)?,
                high: fixed(c.max)?,
            });
        }
        let keys: Vec<_> = table
            .keys
            .iter()
            .map(|s| indices.get(&token(s)).copied())
            .collect();
        let mut settings = BTreeMap::new();
        for row in &table.phonemes {
            if row.settings.len() != keys.len() {
                return Err("phoneme row width differs from keys".into());
            }
            let mut values = Vec::new();
            for (&key, &value) in keys.iter().zip(&row.settings) {
                if let Some(i) = key
                    && value != 0.0
                {
                    values.push((i, fixed(value)?))
                }
            }
            settings.insert(row.code, values);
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
            settings,
            depth,
        })
    }

    pub fn descriptions(&self) -> &[String] {
        &self.descriptions
    }
}

impl Rule {
    fn compile(
        target: usize,
        source: &[Op],
        flex: &Flex,
        depth: &mut usize,
    ) -> Result<Self, String> {
        use Instruction as I;
        if target >= flex.descs.len() || source.len() > 4096 {
            return Err("invalid flex rule target or length".into());
        }
        let mut ops = Vec::with_capacity(source.len());
        let mut top = 0_usize;
        for &op in source {
            let step = match op {
                Op::Const(v) => I::Number(fixed(v)?),
                Op::Fetch1(i) if i < flex.controllers.len() => I::Controller(i),
                Op::Fetch2(i) if i < flex.descs.len() => I::Target(i),
                Op::Fetch1(_) | Op::Fetch2(_) => return Err("invalid flex rule input".into()),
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
                _ => return Err("flex stack underflow".into()),
            };
            *depth = (*depth).max(top);
            ops.push(step)
        }
        if top != 1 {
            return Err("unbalanced flex rule".into());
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
        idle: Option<(&Expression, u64)>,
        voice: Option<VoiceSample<'_>>,
    ) -> Result<(), &'static str> {
        if let Some(base) = base {
            if base.len() != self.values.len() {
                return Err("face controller count differs from rig");
            }
            self.values.copy_from_slice(base);
        } else {
            self.values.fill(PoseValue(0))
        }
        if let Some((expression, at)) = idle {
            expression.apply(self, at)
        }
        if let Some(sample) = voice {
            sample.apply(self)
        }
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
