//! Main graph sends, control heap, sidechains, compressors and limiter.
use super::{Buses, Lanes, Levels, Routing};
use crate::SAMPLE_RATE;
#[cfg(feature = "cook")]
use heatel::{Resource, kv3::Value};
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Dynamics {
    pub threshold: f32,
    pub ratio: f32,
    pub knee: f32,
    pub attack: f32,
    pub release: f32,
    pub rms: f32,
    pub gain: f32,
    pub limiter: f32,
    pub limiter_ratio: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MixGraph {
    pub submixes: Vec<u32>,
    pub commands: Vec<MixCommand>,
    pub heap: Vec<f32>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MixValue {
    Constant(f32),
    Heap(u8),
}
impl MixValue {
    pub fn value(self, heap: &[f32; 256]) -> f32 {
        match self {
            Self::Constant(v) => v,
            Self::Heap(i) => heap[usize::from(i)],
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MixCommand {
    Copy {
        source: u8,
        target: u8,
        gain: MixValue,
    },
    Accumulate {
        source: u8,
        target: u8,
        gain: MixValue,
    },
    ControlCopy {
        source: MixValue,
        target: u8,
        only_negative: bool,
    },
    Sidechain {
        source: u8,
        processor: u8,
    },
    Process {
        source: u8,
        target: u8,
        processor: u8,
    },
    Output {
        source: u8,
        other: u8,
        gain: MixValue,
        other_gain: MixValue,
    },
}
#[cfg(feature = "cook")]
pub(super) fn read_dynamics(bytes: &[u8], mix: &mut Routing) -> Result<(), crate::AudioError> {
    use crate::AudioError;
    let resource = Resource::parse(bytes).map_err(|e| AudioError::Resource(e.to_string()))?;
    let root = resource
        .kv3(b"DATA")
        .ok_or(AudioError::InvalidFormat("VMIX graph has no DATA"))?
        .map_err(|e| AudioError::Resource(e.to_string()))?
        .root;
    let graph = root
        .get("Graphs")
        .and_then(Value::as_array)
        .unwrap_or_default()
        .iter()
        .find(|g| g.get("m_bIsMainGraph") == Some(&Value::Bool(true)))
        .ok_or(AudioError::InvalidFormat("VMIX main graph missing"))?;
    let descriptors = graph
        .get("m_Submixes")
        .and_then(Value::as_array)
        .ok_or(AudioError::InvalidFormat("VMIX submixes missing"))?;
    if descriptors.len() > 32 {
        return Err(AudioError::LimitExceeded("VMIX exceeds 32 submixes"));
    }
    let mut masks = Vec::new();
    let mut explicit = 0u32;
    for s in descriptors {
        let name = text(s, "m_name").ok_or(AudioError::InvalidFormat("unnamed VMIX submix"))?;
        let mask = match text(s, "m_nSendOperator")
            .ok_or(AudioError::InvalidFormat("VMIX send operator missing"))?
        {
            "MIXGROUP_VOICES" => mix
                .groups
                .iter()
                .position(|g| g.name.eq_ignore_ascii_case(name))
                .map_or(0, |i| 1 << i),
            "NAMED_SEND" => {
                let names = s
                    .get("m_SendNames")
                    .and_then(Value::as_array)
                    .unwrap_or_default();
                mix.groups
                    .iter()
                    .enumerate()
                    .filter(|(_, g)| {
                        names
                            .iter()
                            .filter_map(Value::as_str)
                            .any(|s| s.eq_ignore_ascii_case(&g.name))
                    })
                    .fold(0, |mask, (i, _)| mask | (1 << i))
            }
            "INVERSE_TOTAL_SEND" | "NO_VOICES" => 0,
            other => {
                return Err(AudioError::InvalidValue(format!(
                    "unsupported VMIX send operator {other}"
                )));
            }
        };
        explicit |= mask;
        masks.push(mask);
    }
    for (i, s) in descriptors.iter().enumerate() {
        if text(s, "m_nSendOperator") == Some("INVERSE_TOTAL_SEND") {
            masks[i] = ((1u64 << mix.groups.len()) - 1) as u32 & !explicit;
        }
    }
    for p in graph
        .get("m_Processors")
        .and_then(Value::as_array)
        .unwrap_or_default()
    {
        let d = p.get("m_desc").ok_or(AudioError::InvalidFormat(
            "VMIX processor has no descriptor",
        ))?;
        let n = |key| {
            num(d, key)
                .ok_or_else(|| AudioError::InvalidValue(format!("VMIX dynamics lacks {key}")))
        };
        match text(p, "_class") {
            Some("CVMixDynamicsProcessorDesc") => mix.dynamics.push(Dynamics {
                threshold: n("m_fldbCompressionThreshold")?,
                ratio: n("m_flRatio")?,
                knee: n("m_fldbKneeWidth")?,
                attack: n("m_flAttackTimeMS")? / 1000.0,
                release: n("m_flReleaseTimeMS")? / 1000.0,
                rms: n("m_flRMSTimeMS")? / 1000.0,
                gain: n("m_fldbGain")?,
                limiter: n("m_fldbLimiterThreshold")?,
                limiter_ratio: n("m_flLimiterRatio")?,
            }),
            Some("CVMixPresetDSPProcessorDesc") if text(d, "m_effectName") == Some("core.null") => {
                mix.dynamics.push(Dynamics::default())
            }
            other => {
                return Err(AudioError::InvalidValue(format!(
                    "unsupported VMIX processor {other:?}"
                )));
            }
        }
    }
    if mix.dynamics.len() > 32 {
        return Err(AudioError::LimitExceeded("VMIX exceeds 32 processors"));
    }
    let raw_heap = graph
        .get("m_heap")
        .and_then(|v| v.get("m_storage"))
        .and_then(Value::as_array)
        .ok_or(AudioError::InvalidFormat("VMIX heap missing"))?;
    if raw_heap.len() > 256 {
        return Err(AudioError::LimitExceeded("VMIX heap exceeds 256 values"));
    }
    let mut heap = vec![0.0; raw_heap.len()];
    let mut value = |r: Option<&Value>| -> Result<MixValue, AudioError> {
        let Some(r) = r else {
            return Err(AudioError::InvalidFormat("VMIX value reference missing"));
        };
        match text(r, "category") {
            Some("NULL_POINTER") => Ok(MixValue::Constant(1.0)),
            Some("HEAP_OFFSET") => {
                let i = num(r, "index")
                    .ok_or(AudioError::InvalidFormat("VMIX heap index missing"))?
                    as usize;
                let raw = raw_heap
                    .get(i)
                    .and_then(Value::as_u64)
                    .ok_or(AudioError::InvalidFormat("invalid VMIX heap offset"))?;
                let number = f32::from_bits(raw as u32);
                if !number.is_finite() {
                    return Err(AudioError::InvalidFormat("nonfinite VMIX scalar"));
                }
                heap[i] = number;
                Ok(MixValue::Heap(i as u8))
            }
            other => Err(AudioError::InvalidValue(format!(
                "unsupported VMIX scalar reference {other:?}"
            ))),
        }
    };
    let mut commands = Vec::new();
    for c in graph
        .get("m_MixCommands")
        .and_then(Value::as_array)
        .ok_or(AudioError::InvalidFormat("VMIX commands missing"))?
    {
        let index = |key| -> Result<u8, AudioError> {
            let i = c
                .get(key)
                .and_then(|v| num(v, "index"))
                .ok_or(AudioError::InvalidFormat("VMIX submix index missing"))?
                as usize;
            if i >= descriptors.len() {
                return Err(AudioError::InvalidFormat("invalid VMIX submix index"));
            }
            Ok(i as u8)
        };
        let processor = || -> Result<u8, AudioError> {
            let i = num(c, "processor")
                .ok_or(AudioError::InvalidFormat("VMIX processor index missing"))?
                as usize;
            if i >= mix.dynamics.len() {
                return Err(AudioError::InvalidFormat("invalid VMIX processor index"));
            }
            Ok(i as u8)
        };
        use MixCommand::*;
        let command =
            match text(c, "command").ok_or(AudioError::InvalidFormat("VMIX command missing"))? {
                "CMD_SUBMIX_COPY" => Copy {
                    source: index("inputSubmix0")?,
                    target: index("outputSubmix")?,
                    gain: value(c.get("m_nInputValue0"))?,
                },
                "CMD_SUBMIX_ACCUMULATE" => Accumulate {
                    source: index("inputSubmix0")?,
                    target: index("outputSubmix")?,
                    gain: value(c.get("m_nInputValue0"))?,
                },
                "CMD_SUBMIX_PROCESS" => Process {
                    source: index("inputSubmix0")?,
                    target: index("outputSubmix")?,
                    processor: processor()?,
                },
                "CMD_SUBMIX_GENERATE_SIDECHAIN" => Sidechain {
                    source: index("inputSubmix0")?,
                    processor: processor()?,
                },
                name @ ("CMD_CONTROL_COPY" | "CMD_CONTROL_COND_COPY_IF_NEGATIVE") => {
                    let MixValue::Heap(target) = value(c.get("m_nInputValue0"))? else {
                        return Err(AudioError::InvalidFormat("VMIX control target is not heap"));
                    };
                    ControlCopy {
                        source: value(c.get("m_nInputValue1"))?,
                        target,
                        only_negative: name == "CMD_CONTROL_COND_COPY_IF_NEGATIVE",
                    }
                }
                "CMD_SUBMIX_OUTPUTx2" => Output {
                    source: index("inputSubmix0")?,
                    other: index("inputSubmix1")?,
                    gain: value(c.get("m_nInputValue0"))?,
                    other_gain: value(c.get("m_nInputValue1"))?,
                },
                "CMD_SUBMIX_DEBUG" | "CMD_SUBMIX_METER" => continue,
                other => {
                    return Err(AudioError::InvalidValue(format!(
                        "unsupported VMIX command {other}"
                    )));
                }
            };
        if commands.len() >= 256 {
            return Err(AudioError::LimitExceeded("VMIX exceeds 256 commands"));
        }
        commands.push(command);
    }
    mix.graph = Some(MixGraph {
        submixes: masks,
        commands,
        heap,
    });
    Ok(())
}

#[cfg(feature = "cook")]
fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}
#[cfg(feature = "cook")]
fn num(value: &Value, key: &str) -> Option<f32> {
    match value.get(key)? {
        Value::String(s) => s.parse().ok(),
        v => v.as_f64().map(|n| n as f32),
    }
}
impl Levels {
    pub(super) fn sum(&mut self, rules: &Routing, sounding: Lanes, buses: &Buses) -> [f64; 2] {
        let Some(graph) = &rules.graph else {
            return buses
                .iter()
                .fold([0.0; 2], |a, b| [a[0] + b[0], a[1] + b[1]]);
        };
        let mut submixes = [[0.0; 2]; 32];
        for (submix, &groups) in submixes.iter_mut().zip(&graph.submixes) {
            for g in sounding.among(groups).iter() {
                submix[0] += buses[g][0];
                submix[1] += buses[g][1];
            }
        }
        let heap = &mut self.heap;
        heap[..graph.heap.len()].copy_from_slice(&graph.heap);
        let mut output = [0.0; 2];
        let mut sidechains = [None; 32];
        for cmd in &graph.commands {
            use MixCommand::*;
            match *cmd {
                Copy {
                    source,
                    target,
                    gain,
                } => {
                    let g = gain.value(heap) as f64;
                    submixes[target as usize] = submixes[source as usize].map(|x| x * g);
                }
                Accumulate {
                    source,
                    target,
                    gain,
                } => {
                    let source = submixes[source as usize];
                    let g = gain.value(heap) as f64;
                    submixes[target as usize][0] += source[0] * g;
                    submixes[target as usize][1] += source[1] * g;
                }
                ControlCopy {
                    source,
                    target,
                    only_negative,
                } => {
                    if !only_negative || heap[target as usize] < 0.0 {
                        heap[target as usize] = source.value(heap);
                    }
                }
                Sidechain { source, processor } => {
                    let b = submixes[source as usize];
                    sidechains[processor as usize] =
                        Some(((b[0] * b[0] + b[1] * b[1]) * 0.5) as f32);
                }
                Process {
                    source,
                    target,
                    processor,
                } => {
                    let i = usize::from(processor);
                    let mut b = submixes[source as usize];
                    if let (Some(config), Some(curve)) = (rules.dynamics.get(i), self.curves.get(i))
                    {
                        self.states[i].process(config, curve, &mut b, sidechains[i]);
                    }
                    submixes[target as usize] = b;
                }
                Output {
                    source,
                    other,
                    gain,
                    other_gain,
                } => {
                    let a = submixes[source as usize];
                    let b = submixes[other as usize];
                    let ga = gain.value(heap) as f64;
                    let gb = other_gain.value(heap) as f64;
                    output = [a[0] * ga + b[0] * gb, a[1] * ga + b[1] * gb];
                }
            }
        }
        output
    }
}

/// How fast a processor answers, and what it does to a sound it leaves alone.
pub(super) struct Curve {
    rms: f32,
    attack: f32,
    release: f32,
    /// Power below which nothing is reduced, a little short of where that begins.
    quiet: f32,
    idle: f32,
}
impl Curve {
    pub(super) fn new(c: &Dynamics) -> Self {
        let rate = SAMPLE_RATE as f32;
        let answer = |seconds: f32| match seconds > 0.0 {
            true => 1.0 - exp(-1.0 / (seconds * rate)),
            false => 1.0,
        };
        let mut begins = c.threshold - c.knee.max(0.0) * 0.5;
        if c.limiter_ratio > 0.0 {
            begins = begins.min(c.limiter - c.gain);
        }
        Self {
            rms: 1.0 - exp(-1.0 / (c.rms.max(1.0 / rate) * rate)),
            attack: answer(c.attack),
            release: answer(c.release),
            quiet: pow(10.0, (begins - 0.1) / 10.0),
            idle: gain(c, 0.0),
        }
    }
}

fn gain(c: &Dynamics, reduction: f32) -> f32 {
    pow(10., (reduction + c.gain) / 20.0)
}

#[derive(Clone, Default)]
pub(super) struct Compressor {
    rms: f32,
    gain: f32,
}
impl Compressor {
    fn process(
        &mut self,
        c: &Dynamics,
        curve: &Curve,
        sample: &mut [f64; 2],
        sidechain: Option<f32>,
    ) {
        if c.ratio <= 0.0 {
            return;
        }
        let power =
            sidechain.unwrap_or(((sample[0] * sample[0] + sample[1] * sample[1]) * 0.5) as f32);
        self.rms += (power - self.rms) * curve.rms;
        let level = self.rms.max(1e-18);
        let wanted = if level < curve.quiet {
            curve.idle
        } else {
            gain(c, reduction(c, 10.0 * log10(level)))
        };
        if self.gain == 0.0 {
            self.gain = 1.0;
        }
        let coeff = if wanted < self.gain {
            curve.attack
        } else {
            curve.release
        };
        self.gain += (wanted - self.gain) * coeff;
        for x in sample {
            *x *= f64::from(self.gain);
        }
    }
}

/// What the curve of a processor takes from a sound this loud, both in decibels.
fn reduction(c: &Dynamics, db: f32) -> f32 {
    let excess = db - c.threshold;
    let mut reduction = if c.knee > 0.0 && excess.abs() < c.knee * 0.5 {
        let k = excess + c.knee * 0.5;
        (1.0 / c.ratio - 1.0) * (k * k) / (2.0 * c.knee)
    } else if excess > 0.0 {
        (1.0 / c.ratio - 1.0) * excess
    } else {
        0.0
    };
    let limited_db = db + reduction + c.gain;
    if c.limiter_ratio > 0.0 && limited_db > c.limiter {
        reduction += (1.0 / c.limiter_ratio - 1.0) * (limited_db - c.limiter);
    }
    reduction
}

use libm::{expf as exp, log10f as log10, powf as pow};
