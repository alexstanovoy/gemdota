//! Authored routing, bus levels, layer envelopes and the VMIX output graph.
pub(crate) mod graph;

#[cfg(feature = "cook")]
use crate::SAMPLE_RATE;
use crate::time::UNIT;
#[cfg(feature = "cook")]
use heatel::{
    Budget,
    sound::{GroupLevel, read_sound_mixer},
};
use std::sync::Arc;

pub(crate) const GROUPS: usize = 32;
pub(crate) type Buses = [[f64; 2]; GROUPS];

/// The groups a voice is on. All others are silent, and add nothing to any sum.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct Lanes(u32);
impl Lanes {
    /// Whether the group was silent until now.
    fn add(&mut self, group: usize) -> bool {
        let silent = self.0 & (1 << group) == 0;
        self.0 |= 1 << group;
        silent
    }
    /// Those of them that `mask` holds too, in order.
    fn among(self, mask: u32) -> Self {
        Self(self.0 & mask)
    }
    fn iter(self) -> impl Iterator<Item = usize> {
        let rest = |&left: &u32| Some(left & left.wrapping_sub(1)).filter(|&left| left != 0);
        let first = Some(self.0).filter(|&all| all != 0);
        std::iter::successors(first, rest).map(|left| left.trailing_zeros() as usize)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GroupId(pub(crate) u8);
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MixId(pub(crate) u8);

/// High-level user volume bus category mapped from authored `soundmixers.txt` groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusCategory {
    Game,
    Music,
    Voice,
}

/// User volume multipliers in thousandths (`0..=1000`, where `1000` is unity gain).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioGains {
    pub master: u32,
    pub game: u32,
    pub music: u32,
    pub voice: u32,
}

impl AudioGains {
    pub const UNITY: Self = Self {
        master: 1000,
        game: 1000,
        music: 1000,
        voice: 1000,
    };

    #[must_use]
    pub const fn clamped(self) -> Self {
        Self {
            master: if self.master > 1000 {
                1000
            } else {
                self.master
            },
            game: if self.game > 1000 { 1000 } else { self.game },
            music: if self.music > 1000 { 1000 } else { self.music },
            voice: if self.voice > 1000 { 1000 } else { self.voice },
        }
    }

    #[must_use]
    pub fn category_scale(self, category: BusCategory) -> f64 {
        let raw = match category {
            BusCategory::Game => self.game,
            BusCategory::Music => self.music,
            BusCategory::Voice => self.voice,
        };
        f64::from(raw.min(1000)) / 1000.0
    }

    #[must_use]
    pub fn master_scale(self) -> f64 {
        f64::from(self.master.min(1000)) / 1000.0
    }
}

impl Default for AudioGains {
    fn default() -> Self {
        Self::UNITY
    }
}

#[derive(Debug, PartialEq)]
pub(crate) struct Group {
    pub name: String,
    pub path: String,
    pub class: String,
    pub minimum: Option<i64>,
    pub priority: i32,
    pub duck_gain: Option<f32>,
    pub threshold: Option<f32>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Layer {
    pub levels: Vec<(usize, f32)>,
    pub triggers: Vec<Trigger>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Trigger {
    pub group: usize,
    pub threshold: f32,
    pub amount: f32,
    pub attack: u32,
    pub release: u32,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Mix {
    pub name: String,
    pub gain: [i64; GROUPS],
    pub level: [i64; GROUPS],
}

#[derive(Debug, PartialEq)]
pub struct Routing {
    pub(crate) groups: Vec<Group>,
    pub(crate) mixes: Vec<Mix>,
    pub(crate) layers: Vec<Layer>,
    pub(crate) dynamics: Vec<graph::Dynamics>,
    pub(crate) graph: Option<graph::MixGraph>,
}

impl Default for Routing {
    fn default() -> Self {
        Self {
            groups: vec![Group {
                name: String::new(),
                path: String::new(),
                class: String::new(),
                minimum: None,
                priority: 0,
                duck_gain: None,
                threshold: None,
            }],
            mixes: vec![Mix {
                name: String::new(),
                gain: [UNIT; GROUPS],
                level: [UNIT; GROUPS],
            }],
            layers: Vec::new(),
            dynamics: Vec::new(),
            graph: None,
        }
    }
}

pub(crate) fn fixed(number: f32) -> i64 {
    (f64::from(number) * UNIT as f64).round() as i64
}

impl Routing {
    #[cfg(feature = "cook")]
    pub fn read(bytes: &[u8], main_graph: Option<&[u8]>) -> Result<Self, crate::AudioError> {
        use crate::AudioError;
        let source = read_sound_mixer(bytes, &mut Budget::new(16 << 20))
            .map_err(|e| AudioError::Resource(e.to_string()))?;
        if source.groups.is_empty() || source.groups.len() > GROUPS || source.mixes.is_empty() {
            return Err(AudioError::InvalidFormat(
                "expected 1..=32 groups and a base mix",
            ));
        }
        let mut rules = Self {
            groups: source
                .groups
                .into_iter()
                .map(|g| Group {
                    name: g.name,
                    path: g.path_substring,
                    class: g.class_substring,
                    priority: g.priority,
                    minimum: g.sound_level_min.map(fixed),
                    duck_gain: g.is_ducked.then_some(g.duck_to_percent / 100.),
                    threshold: g.causes_ducking.then_some(g.ducker_threshold / 100.),
                })
                .collect(),
            mixes: Vec::new(),
            layers: Vec::new(),
            dynamics: Vec::new(),
            graph: None,
        };
        let index = |name: &str| {
            rules
                .groups
                .iter()
                .position(|g| g.name.eq_ignore_ascii_case(name))
                .ok_or_else(|| AudioError::Validation(format!("unknown mix group {name}")))
        };
        let gain = |level: &GroupLevel| level.volume * (1. - level.mute);
        for mix in source.mixes {
            let mut out = Mix {
                name: mix.name,
                gain: [UNIT; GROUPS],
                level: [UNIT; GROUPS],
            };
            for entry in &mix.levels {
                let i = index(&entry.group)?;
                out.gain[i] = fixed(gain(entry));
                out.level[i] = fixed(entry.level);
            }
            rules.mixes.push(out);
        }
        for layer in source.layers {
            let mut output = Layer {
                levels: Vec::new(),
                triggers: Vec::new(),
            };
            for entry in &layer.levels {
                output.levels.push((index(&entry.group)?, gain(entry)));
            }
            let frames = |seconds: f32| (seconds * SAMPLE_RATE as f32).round() as u32;
            for t in layer.triggers {
                output.triggers.push(Trigger {
                    group: index(&t.trigger)?,
                    threshold: t.threshold,
                    amount: t.amount,
                    attack: frames(t.attack),
                    release: frames(t.release),
                });
            }
            rules.layers.push(output);
        }
        if let Some(bytes) = main_graph {
            graph::read_dynamics(bytes, &mut rules)?;
        }
        Ok(rules)
    }

    pub fn group_count(&self) -> usize {
        self.groups.len()
    }
    pub fn mix_count(&self) -> usize {
        self.mixes.len()
    }
    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }
    pub fn group(&self, name: &str) -> Option<GroupId> {
        self.groups
            .iter()
            .position(|g| g.name.eq_ignore_ascii_case(name))
            .map(|i| GroupId(i as u8))
    }
    pub fn mix(&self, name: &str) -> Option<MixId> {
        self.mixes
            .iter()
            .position(|m| m.name.eq_ignore_ascii_case(name))
            .map(|i| MixId(i as u8))
    }
    pub fn priority(&self, id: GroupId) -> i32 {
        self.groups[id.0 as usize].priority
    }
    #[must_use]
    pub fn bus_category(&self, id: GroupId) -> BusCategory {
        let Some(group) = self.groups.get(id.0 as usize) else {
            return BusCategory::Game;
        };
        let name = group.name.as_str();
        if name.eq_ignore_ascii_case("Music") || name.eq_ignore_ascii_case("HeroPick") {
            BusCategory::Music
        } else if name.eq_ignore_ascii_case("VO")
            || name.eq_ignore_ascii_case("VOFX")
            || name.eq_ignore_ascii_case("Announcer")
            || name.eq_ignore_ascii_case("Debut_VO")
            || name.eq_ignore_ascii_case("voip")
        {
            BusCategory::Voice
        } else {
            BusCategory::Game
        }
    }
    pub fn gain_millionths(&self, mix: MixId, id: GroupId) -> i64 {
        self.mixes[mix.0 as usize].gain[id.0 as usize]
    }
    pub fn level(&self, mix: MixId, id: GroupId) -> i64 {
        self.mixes[mix.0 as usize].level[id.0 as usize]
    }
    /// First matching rule wins. The priority is used for stealing only.
    pub fn route(
        &self,
        name: &str,
        path: &str,
        class: &str,
        level_millionths: i64,
    ) -> Option<GroupId> {
        if let Some(id) = self.group(name) {
            return Some(id);
        }
        let matches = |value: &str, substr: &str| {
            substr.is_empty()
                || value
                    .as_bytes()
                    .windows(substr.len())
                    .any(|part| part.eq_ignore_ascii_case(substr.as_bytes()))
        };
        self.groups
            .iter()
            .position(|g| {
                matches(path, &g.path)
                    && matches(class, &g.class)
                    && g.minimum.is_none_or(|minimum| level_millionths >= minimum)
            })
            .map(|i| GroupId(i as u8))
    }
}

#[derive(Clone, Default)]
struct Envelope {
    from: f32,
    target: f32,
    elapsed: u32,
    frames: u32,
}
impl Envelope {
    fn step(&mut self, t: &Trigger, active: bool) -> f32 {
        let value = if self.elapsed >= self.frames {
            self.target
        } else {
            self.from + (self.target - self.from) * (self.elapsed as f32 / self.frames as f32)
        };
        let target = if active { t.amount } else { 0. };
        if target != self.target {
            self.from = value;
            self.target = target;
            self.elapsed = 0;
            let full = if target > value { t.attack } else { t.release };
            self.frames = ((target - value).abs() * full as f32).round() as u32;
        }
        self.elapsed = self.elapsed.saturating_add(1);
        if self.frames == 0 { target } else { value }
    }

    /// Whether the last step gave its target, as every later one will.
    fn settled(&self) -> bool {
        self.elapsed > self.frames
    }
}

#[derive(Clone)]
pub(crate) struct Levels {
    envelopes: Vec<Envelope>,
    pub(crate) gain: [f32; GROUPS],
    /// What `gain` was found for, while no envelope is on its way.
    settled: Option<(MixId, Lanes, [f32; GROUPS])>,
    curves: Arc<[graph::Curve]>,
    /// What the graph computes for a frame before it is mixed.
    heap: [f32; 256],
    states: Vec<graph::Compressor>,
}
impl Levels {
    pub(crate) fn new(rules: &Routing) -> Self {
        Self {
            envelopes: vec![
                Envelope::default();
                rules.layers.iter().map(|l| l.triggers.len()).sum()
            ],
            gain: [1.; GROUPS],
            settled: None,
            curves: rules.dynamics.iter().map(graph::Curve::new).collect(),
            heap: [0.; 256],
            states: vec![graph::Compressor::default(); rules.dynamics.len()],
        }
    }
    pub(crate) fn output(
        &mut self,
        rules: &Routing,
        mix: MixId,
        sounding: Lanes,
        activity: &[f32; GROUPS],
        buses: &mut Buses,
    ) -> [f64; 2] {
        let same = |(old, lanes, before): &(MixId, Lanes, [f32; GROUPS])| {
            (*old, *lanes) == (mix, sounding) && sounding.iter().all(|i| before[i] == activity[i])
        };
        if !self.settled.as_ref().is_some_and(same) {
            self.follow(rules, mix, activity);
            let settled = self.envelopes.iter().all(Envelope::settled);
            self.settled = settled.then_some((mix, sounding, *activity));
        }
        for i in sounding.iter() {
            buses[i] = buses[i].map(|sample| sample * f64::from(self.gain[i]));
        }
        self.sum(rules, sounding, buses)
    }

    /// Find the gain of every group for one frame, and move the envelopes past it.
    fn follow(&mut self, rules: &Routing, mix: MixId, activity: &[f32; GROUPS]) {
        let base = &rules.mixes[mix.0 as usize];
        for (i, group) in rules.groups.iter().enumerate() {
            self.gain[i] = base.gain[i] as f32 / UNIT as f32;
            if let Some(duck) = group.duck_gain {
                for (n, g) in rules.groups.iter().enumerate() {
                    if g.threshold
                        .is_some_and(|threshold| activity[n] >= threshold)
                    {
                        self.gain[i] *= duck;
                    }
                }
            }
        }
        let mut envelopes = self.envelopes.iter_mut();
        for layer in &rules.layers {
            let mut amount = 0_f32;
            for t in &layer.triggers {
                let active = base.gain[t.group] > 0 && activity[t.group] >= t.threshold;
                amount = amount.max(
                    envelopes
                        .next()
                        .expect("one envelope per trigger")
                        .step(t, active),
                );
            }
            if amount != 0. {
                for &(i, volume) in &layer.levels {
                    self.gain[i] *= 1. + (volume - 1.) * amount;
                }
            }
        }
    }

    fn reset(&mut self) {
        self.gain.fill(1.);
        self.settled = None;
        self.states.fill(graph::Compressor::default());
        self.envelopes.fill(Envelope::default());
    }
}
mod pull;
pub use pull::{Meters, Mixer, PullError};
#[cfg(test)]
mod tests;
