use super::{FacePose, ONE, Value, blend, fixed, mul, narrow};
use heatel::{
    face::Scene,
    sound::{Lipsync, MorphCurves, token},
};

// Build 6997 voice settings use a forward 80 ms box and no phoneme delay.
const FILTER: i64 = 80_000;

fn micros(t: f32) -> Result<i64, String> {
    let value = (f64::from(t) * 1_000_000.0).round();
    if value.abs() <= u32::MAX as f64 {
        Ok(value as i64)
    } else {
        Err("invalid facial key time".into())
    }
}
fn fraction(n: i64, d: i64) -> Value {
    if d <= 0 {
        return ONE;
    }
    ((n.clamp(0, d) << 16) / d) as Value
}

#[derive(Clone, Copy)]
struct Key {
    at: i64,
    value: Value,
}

fn keys(samples: &[(f32, f32)]) -> Result<Vec<Key>, String> {
    if samples.len() > 16384 {
        return Err("facial track too long".into());
    }
    let keys = samples
        .iter()
        .map(|&(t, v)| {
            Ok(Key {
                at: micros(t)?,
                value: fixed(v)?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    if !keys.is_sorted_by_key(|k| k.at) {
        return Err("unordered facial track".into());
    }
    Ok(keys)
}

fn interval(keys: &[Key], at: i64) -> (usize, usize, Value) {
    let upper = keys.partition_point(|k| k.at <= at);
    let a = upper.saturating_sub(1);
    let b = upper.min(keys.len() - 1);
    (a, b, fraction(at - keys[a].at, keys[b].at - keys[a].at))
}

struct Phone {
    start: i64,
    end: i64,
    code: u32,
}
struct Curves {
    ease_in: i64,
    ease_out: i64,
    channels: Vec<(u32, Vec<Key>)>,
}

/// Shared compiled VSND sentence and optional VCD expression. Speaker authorization
/// and cursor ownership stay with the audio engine.
pub struct VoiceTrack {
    phones: Vec<Phone>,
    emphasis: Vec<Key>,
    curves: Option<Curves>,
    expression: Option<Expression>,
}

#[derive(Clone, Copy)]
pub struct VoiceSample<'a> {
    pub track: &'a VoiceTrack,
    /// Audible source microseconds after pitch, trim, pause and seek.
    pub micros: u64,
    /// VCD scene microseconds including the authored speech offset.
    pub scene_micros: u64,
}

impl VoiceTrack {
    pub fn compile(lips: Option<&Lipsync>, scene: Option<&Scene>) -> Result<Self, String> {
        let empty = Lipsync::default();
        let line = lips.unwrap_or(&empty);
        if line.phonemes.len() > 8192 {
            return Err("too many phonemes".into());
        }
        let mut phones = Vec::with_capacity(line.phonemes.len());
        for phone in &line.phonemes {
            let start = micros(phone.start)?;
            let end = micros(phone.end)?;
            if end < start || phones.last().is_some_and(|p: &Phone| p.start > start) {
                return Err("unordered phoneme interval".into());
            }
            phones.push(Phone {
                start,
                end,
                code: phone.code,
            });
        }
        Ok(Self {
            phones,
            emphasis: keys(&line.emphasis)?,
            curves: line.morph.as_ref().map(Curves::compile).transpose()?,
            expression: scene.map(Expression::compile).transpose()?,
        })
    }

    /// The current sound, separate from the overlapping shapes used to say it.
    pub fn phoneme(&self, time: u64) -> Option<u32> {
        let time = i64::try_from(time).ok()?;
        let next = self.phones.partition_point(|p| p.start <= time);
        let p = self.phones.get(next.checked_sub(1)?)?;
        (time < p.end).then_some(p.code)
    }

    fn shapes(&self, pose: &mut FacePose<'_>, at: i64) {
        let gain = if self.emphasis.is_empty() {
            ONE
        } else {
            let (a, b, t) = interval(&self.emphasis, at);
            blend(self.emphasis[a].value, self.emphasis[b].value, t).clamp(0, ONE) * 2
        };
        let end = at + FILTER;
        for p in self.phones.iter().take_while(|p| p.start < end) {
            let overlap = p.end.min(end) - p.start.max(at);
            if overlap <= 0 {
                continue;
            }
            if let Some(settings) = pose.rig.settings.get(&p.code) {
                let amount = mul(gain, fraction(overlap, FILTER));
                for &(i, value) in settings {
                    pose.values[i].0 = pose.values[i].0.saturating_add(mul(value, amount))
                }
            }
        }
    }
}

impl VoiceSample<'_> {
    pub(super) fn apply(self, pose: &mut FacePose<'_>) {
        if let Some(scene) = &self.track.expression {
            scene.apply(pose, self.scene_micros)
        }
        if self.micros > u64::from(u32::MAX) {
            return;
        }
        let at = self.micros as i64;
        self.track.shapes(pose, at);
        if let Some(curves) = &self.track.curves {
            curves.apply(pose, at)
        }
    }
}

impl Curves {
    fn compile(c: &MorphCurves) -> Result<Self, String> {
        if c.times.is_empty()
            || c.times.len() > 16384
            || c.names.len() > 256
            || c.times.len() != c.values.len()
            || c.values.iter().any(|row| row.len() != c.names.len())
        {
            return Err("invalid audio morph dimensions".into());
        }
        let mut channels = Vec::with_capacity(c.names.len());
        for (i, &name) in c.names.iter().enumerate() {
            let track = c
                .times
                .iter()
                .zip(&c.values)
                .map(|(&at, row)| {
                    Ok(Key {
                        at: micros(at)?,
                        value: fixed(row[i])?,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            if !track.is_sorted_by_key(|k| k.at) {
                return Err("unordered morph samples".into());
            }
            channels.push((name, track));
        }
        Ok(Self {
            ease_in: micros(c.ease_in)?,
            ease_out: micros(c.ease_out)?,
            channels,
        })
    }

    fn apply(&self, pose: &mut FacePose<'_>, at: i64) {
        let Some((_, timeline)) = self.channels.first() else {
            return;
        };
        let first = timeline[0].at.max(0);
        let last = timeline[timeline.len() - 1].at;
        if at < first || at > last {
            return;
        }
        let gain = mul(
            fraction(at - first, self.ease_in),
            fraction(last - at, self.ease_out),
        );
        let (a, b, t) = interval(timeline, at);
        for (hash, keys) in &self.channels {
            let Some(&i) = pose.rig.indices.get(hash) else {
                continue;
            };
            let ctrl = &pose.rig.controllers[i];
            let sample = blend(keys[a].value, keys[b].value, t).clamp(0, ONE);
            let value = blend(ctrl.low, ctrl.high, sample);
            pose.values[i].0 = pose.values[i].0.saturating_add(mul(value, gain));
        }
    }
}

struct Track {
    hash: u32,
    low: Value,
    high: Value,
    points: Vec<Key>,
}
struct Event {
    start: i64,
    end: i64,
    ramp: Vec<Key>,
    slopes: Vec<[Value; 2]>,
    tracks: Vec<Track>,
}

pub struct Expression {
    looping: Option<(i64, i64)>,
    events: Vec<Event>,
}

impl Expression {
    pub fn compile(scene: &Scene) -> Result<Self, String> {
        let mut events = Vec::new();
        let mut budget = 1 << 20_usize;
        let mut charge = |n: usize| -> Result<(), String> {
            budget = usize::checked_sub(budget, n).ok_or("VCD expression budget exceeded")?;
            Ok(())
        };
        charge(scene.events.len())?;
        for event in &scene.events {
            charge(event.ramp.len())?;
            charge(event.tracks.len())?;
            let mut ramp = Vec::new();
            let mut slopes = Vec::new();
            for k in &event.ramp {
                ramp.push(Key {
                    at: micros(k.x)?,
                    value: fixed(k.y)?,
                });
                slopes.push([fixed(k.slope_in)?, fixed(k.slope_out)?]);
            }
            if !ramp.is_sorted_by_key(|k| k.at) {
                return Err("unordered VCD ramp".into());
            }
            let mut tracks = Vec::new();
            for t in &event.tracks {
                if t.samples.is_empty() {
                    continue;
                }
                charge(t.samples.len())?;
                tracks.push(Track {
                    hash: token(&t.name),
                    low: fixed(t.min)?,
                    high: fixed(t.max)?,
                    points: keys(&t.samples)?,
                });
            }
            events.push(Event {
                start: micros(event.start)?,
                end: micros(event.end)?,
                ramp,
                slopes,
                tracks,
            })
        }
        let looping = scene
            .looping
            .map(|(a, b)| Ok::<_, String>((micros(a)?, micros(b)?)))
            .transpose()?;
        Ok(Self { looping, events })
    }

    pub(super) fn apply(&self, pose: &mut FacePose<'_>, time: u64) {
        let mut at = time.min(i64::MAX as u64) as i64;
        if let Some((start, end)) = self.looping
            && end > start
            && at >= end
        {
            at = start + (at.saturating_sub(end)).rem_euclid(end - start);
        }
        for event in &self.events {
            if !(event.start..=event.end).contains(&at) {
                continue;
            }
            let elapsed = at - event.start;
            let weight = if event.ramp.is_empty() {
                ONE
            } else {
                let (a, b, t) = interval(&event.ramp, elapsed);
                let span = event.ramp[b].at - event.ramp[a].at;
                let tangent = |s: Value| scale(i64::from(s), span, 1_000_000);
                hermite(
                    event.ramp[a].value,
                    event.ramp[b].value,
                    tangent(event.slopes[a][1]),
                    tangent(event.slopes[b][0]),
                    t,
                )
            };
            for track in &event.tracks {
                let Some(&i) = pose.rig.indices.get(&track.hash) else {
                    continue;
                };
                let target = blend(track.low, track.high, spline(&track.points, elapsed));
                pose.values[i].0 = blend(pose.values[i].0, target, weight);
            }
        }
    }
}

fn scale(delta: i64, n: i64, d: i64) -> Value {
    if d <= 0 {
        return 0;
    }
    (i128::from(delta) * i128::from(n) / i128::from(d))
        .clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as Value
}

fn spline(keys: &[Key], time: i64) -> Value {
    let (a, b, t) = interval(keys, time);
    let left = keys[a.saturating_sub(1)];
    let right = keys[(b + 1).min(keys.len() - 1)];
    let (a, b) = (keys[a], keys[b]);
    let change = i64::from(b.value) - i64::from(a.value);
    let tangent = |x: Key, y: Key| {
        let slope = scale(
            i64::from(y.value) - i64::from(x.value),
            b.at - a.at,
            y.at - x.at,
        );
        narrow((change + i64::from(slope)) / 2)
    };
    hermite(a.value, b.value, tangent(left, a), tangent(b, right), t)
}

fn hermite(a: Value, b: Value, out: Value, incoming: Value, t: Value) -> Value {
    let t2 = mul(t, t);
    let t3 = mul(t2, t);
    let value = blend(a, b, (3 * t2 - 2 * t3).clamp(0, ONE));
    value
        .saturating_add(mul(out, t3 - 2 * t2 + t))
        .saturating_add(mul(incoming, t3 - t2))
        .clamp(0, ONE)
}
