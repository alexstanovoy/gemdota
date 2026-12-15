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

pub(crate) const GROUPS: usize = 32;
pub(crate) type Buses = [[f64; 2]; GROUPS];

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
}

#[derive(Clone)]
pub(crate) struct Levels {
    envelopes: Vec<Envelope>,
    pub(crate) gain: [f32; GROUPS],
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
            states: vec![graph::Compressor::default(); rules.dynamics.len()],
        }
    }
    pub(crate) fn output(
        &mut self,
        rules: &Routing,
        mix: MixId,
        activity: &[f32; GROUPS],
        buses: &mut Buses,
    ) -> [f64; 2] {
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
        for (bus, gain) in buses.iter_mut().zip(self.gain).take(rules.groups.len()) {
            for sample in bus {
                *sample *= f64::from(gain);
            }
        }
        self.sum(rules, buses)
    }
}

impl Levels {
    fn reset(&mut self) {
        self.gain.fill(1.);
        self.states.fill(graph::Compressor::default());
        self.envelopes.fill(Envelope::default());
    }
}
mod pull;
pub use pull::{Meters, Mixer, PullError};
#[cfg(test)]
mod tests;
