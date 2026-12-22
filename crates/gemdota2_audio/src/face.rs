//! Facial controls are evaluated from the audible source cursor. They stay in
//! authored channel order so the model's flex rules can combine them downstream.
use crate::{
    Face,
    mix::fixed,
    space::{div, mul},
    time::UNIT,
};
use heatel::{
    face::PhonemeTable,
    sound::{Lipsync, MorphCurves, token},
};
use std::collections::BTreeMap;

// Build 6997 forward phoneme filter and baked envelope channel token.
const FILTER_MICROS: i64 = 80_000;
const MORPH_ENVELOPE: u32 = 0xbd33_1c40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// Absolute controller value in a choreography scene.
    Expression,
    /// Additive setting from the phoneme table.
    Viseme,
    /// Baked value normalized to the model controller's range.
    Morph,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flex {
    pub channel: Channel,
    pub controller: u32,
    pub value_millionths: i64,
    pub weight_millionths: i64,
}

/// How each sound of speech sets the controls of a face, both by the token of their name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Phonemes {
    settings: BTreeMap<u32, Vec<(u32, i64)>>,
}
gemdota2_wire::wire!(Phonemes { settings });

impl Phonemes {
    #[cfg(test)]
    pub(crate) fn sample() -> Self {
        Self {
            settings: BTreeMap::from([(97, vec![(token("jaw_open"), UNIT / 2)])]),
        }
    }

    /// Read the phoneme table every hero shares.
    pub fn read(bytes: &[u8]) -> Result<Self, crate::AudioError> {
        let table =
            PhonemeTable::parse(bytes).map_err(|e| crate::AudioError::Resource(e.to_string()))?;
        let keys = table.keys.iter().map(|k| token(k));
        let rows = table.phonemes.into_iter().map(|p| {
            let values = keys.clone().zip(p.settings.into_iter().map(fixed));
            (p.code, values.filter(|x| x.1 != 0).collect())
        });
        Ok(Self {
            settings: rows.collect(),
        })
    }
}

fn blend(a: i64, b: i64, t: i64) -> i64 {
    a.saturating_add(mul(b.saturating_sub(a), t))
}
fn bracket<T>(keys: &[T], at: i64, time: impl Fn(&T) -> i64) -> Option<(usize, usize, i64)> {
    let end = keys.len().checked_sub(1)?;
    let upper = keys.partition_point(|k| time(k) <= at);
    let a = upper.saturating_sub(1);
    let b = upper.min(end);
    let start = time(&keys[a]);
    let t = div(
        at.saturating_sub(start),
        time(&keys[b]).saturating_sub(start),
    );
    Some((a, b, t.clamp(0, UNIT)))
}
fn sample(keys: &[(f32, f32)], at: i64) -> Option<i64> {
    let (a, b, t) = bracket(keys, at, |p| fixed(p.0))?;
    Some(blend(fixed(keys[a].1), fixed(keys[b].1), t))
}

impl Face<'_> {
    /// Emit contributions without a temporary controller buffer. Apply expression
    /// weights in order, then accumulate the two speech channels before skinning.
    pub fn sample(&self, table: &Phonemes, mut emit: impl FnMut(Flex)) {
        self.expression_controls(&mut emit);
        let Some(lips) = self.lips else { return };
        let at = self.micros.min(i64::MAX as u64) as i64;
        table.visemes(lips, at, &mut emit);
        if let Some(morph) = &lips.morph {
            morph_controls(morph, at, &mut emit);
        }
    }

    fn expression_controls(&self, emit: &mut impl FnMut(Flex)) {
        let Some(scene) = self.expression else { return };
        let mut time = self.scene_micros.min(i64::MAX as u64) as i64;
        if let Some((start, end)) = scene.looping {
            let (start, end) = (fixed(start), fixed(end));
            if time >= end && end > start {
                time = start + time.saturating_sub(end) % end.saturating_sub(start);
            }
        }
        for event in &scene.events {
            if !(fixed(event.start)..=fixed(event.end)).contains(&time) {
                continue;
            }
            let at = time.saturating_sub(fixed(event.start));
            let weight = bracket(&event.ramp, at, |k| fixed(k.x)).map_or(UNIT, |(a, b, t)| {
                let (a, b) = (event.ramp[a], event.ramp[b]);
                let span = fixed(b.x).saturating_sub(fixed(a.x));
                let u = UNIT - t;
                let (leaving, arriving) = (mul(u, fixed(a.slope_out)), mul(t, fixed(b.slope_in)));
                let slopes = mul(span, mul(mul(u, t), leaving.saturating_sub(arriving)));
                let smooth = mul(mul(t, t), 3 * UNIT - 2 * t);
                let weight = blend(fixed(a.y), fixed(b.y), smooth);
                weight.saturating_add(slopes).clamp(0, UNIT)
            });
            for track in &event.tracks {
                if let Some(v) = sample(&track.samples, at) {
                    emit(Flex {
                        channel: Channel::Expression,
                        controller: token(&track.name),
                        value_millionths: blend(
                            fixed(track.min),
                            fixed(track.max),
                            v.clamp(0, UNIT),
                        ),
                        weight_millionths: weight,
                    });
                }
            }
        }
    }
}

impl Phonemes {
    fn visemes(&self, lips: &Lipsync, time: i64, emit: &mut impl FnMut(Flex)) {
        let intensity = sample(&lips.emphasis, time).unwrap_or(UNIT / 2);
        let emphasis = if (400_000..=600_000).contains(&intensity) {
            UNIT
        } else {
            2 * intensity.clamp(400_000, 600_000)
        };
        let mut width = FILTER_MICROS;
        for (index, p) in lips.phonemes.iter().enumerate() {
            if fixed(p.start) >= time {
                break;
            }
            if time >= fixed(p.end) {
                continue;
            }
            let duration = fixed(p.end).saturating_sub(fixed(p.start));
            let span = lips.phonemes.get(index + 1).map_or(duration, |next| {
                let end = if fixed(p.end) == fixed(next.start) {
                    fixed(next.end)
                } else {
                    fixed(next.start)
                };
                duration.min(end.saturating_sub(time))
            });
            width = width.max(span);
            break;
        }
        for p in &lips.phonemes {
            if fixed(p.start) >= time.saturating_add(width) {
                break;
            }
            let end = fixed(p.end).min(time.saturating_add(width));
            let overlap = end.saturating_sub(fixed(p.start).max(time));
            if overlap <= 0 {
                continue;
            }
            let Some(row) = self.settings.get(&p.code) else {
                continue;
            };
            let weight = mul(emphasis, div(overlap, width));
            for &(controller, value) in row {
                emit(Flex {
                    channel: Channel::Viseme,
                    controller,
                    value_millionths: value,
                    weight_millionths: weight,
                });
            }
        }
    }
}

fn morph_controls(m: &MorphCurves, at: i64, emit: &mut impl FnMut(Flex)) {
    let offset = m.times.partition_point(|&s| fixed(s) < 0);
    let times = &m.times[offset..];
    let Some((a, b, t)) = bracket(times, at, |s| fixed(*s)) else {
        return;
    };
    let first = fixed(times[0]);
    let start = if offset == 0 { first } else { 0 };
    let last = fixed(times[times.len() - 1]);
    if at < start || at > last {
        return;
    }
    let value = |i: usize| {
        blend(
            fixed(m.values[offset + a][i]),
            fixed(m.values[offset + b][i]),
            t,
        )
        .clamp(0, UNIT)
    };
    let ease = |span, dx| {
        if span <= 0 {
            UNIT
        } else {
            div(dx, span).clamp(0, UNIT)
        }
    };
    let envelope = m
        .names
        .iter()
        .position(|&key| key == MORPH_ENVELOPE)
        .map_or(UNIT, value);
    let (since, left) = (at.saturating_sub(start), last.saturating_sub(at));
    let weight = [
        ease(first.saturating_sub(start), since),
        ease(fixed(m.ease_in), since),
        ease(fixed(m.ease_out), left),
    ]
    .into_iter()
    .fold(envelope, mul);
    for (i, &controller) in m.names.iter().enumerate() {
        if controller != MORPH_ENVELOPE {
            emit(Flex {
                channel: Channel::Morph,
                controller,
                value_millionths: value(i),
                weight_millionths: weight,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ClipId, Cursor, VoiceId};
    use heatel::{
        face::{FlexEvent, FlexTrack, RampKey, Scene},
        sound::Phoneme,
    };

    /// A line whose every number is as far out as a number goes.
    fn extreme(far: f32) -> (Scene, Lipsync) {
        let key = |x: f32| RampKey {
            x,
            y: -x,
            slope_in: x,
            slope_out: -x,
        };
        let scene = Scene {
            looping: Some((-far, far)),
            events: vec![FlexEvent {
                start: -far,
                end: far,
                ramp: vec![key(-far), key(far)],
                tracks: vec![FlexTrack {
                    name: "smile".into(),
                    min: far,
                    max: -far,
                    samples: vec![(-far, far), (far, -far)],
                }],
            }],
        };
        let phoneme = |start, end| Phoneme {
            start,
            end,
            code: 97,
        };
        let lips = Lipsync {
            phonemes: vec![phoneme(-far, far), phoneme(far, -far), phoneme(-far, 0.)],
            emphasis: vec![(-far, far), (far, -far)],
            morph: Some(MorphCurves {
                names: vec![MORPH_ENVELOPE, 7],
                times: vec![-far, 0., far],
                values: vec![vec![far, -far]; 3],
                ease_in: -far,
                ease_out: far,
            }),
        };
        (scene, lips)
    }

    #[test]
    fn a_line_with_numbers_beyond_any_clock_moves_a_face_within_its_reach() {
        let table = Phonemes::sample();
        for far in [1e9, f32::MAX] {
            let (scene, lips) = extreme(far);
            for micros in [0, 1, 1_000_000, u64::MAX] {
                let face = Face {
                    voice: VoiceId(0),
                    clip: ClipId(0),
                    cursor: Cursor::at(0),
                    micros,
                    scene_micros: micros,
                    lips: Some(&lips),
                    expression: Some(&scene),
                };
                face.sample(&table, |flex| {
                    let weight = flex.weight_millionths;
                    assert!((0..=UNIT).contains(&weight), "{far} at {micros}: {flex:?}");
                });
            }
        }
    }
}
