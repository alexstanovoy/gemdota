//! Key sampling in model coordinates. 16 fractional bits for positions and Q2.30 XYZW rotations.
use crate::{BoneId, Clip, Cycle, DecodeError, PoseValue, Rate, Span, Weight, graph::micros};
use heatel::anim::{AnimationInfo, Keys, SourceTracks};
use std::num::NonZeroU32;

const UNIT: i32 = 1 << 30;
const SCALE: i32 = 1 << 16;

/// Per-graph budget for expanded key data, separate from the reader's per-clip limits.
pub(crate) const MAX_TRACK_BYTES: usize = 256 * 1024 * 1024;
/// Deterministic per-clip budget used by lazy decoding so clip validity never depends on play order.
pub(crate) const MAX_CLIP_TRACK_BYTES: usize = 32 * 1024 * 1024;

fn lerp(a: i32, b: i32, weight: Weight) -> i32 {
    let delta = i64::from(b) - i64::from(a);
    (i64::from(a) + ((delta * i64::from(weight.bits())) >> 16)) as i32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rotation([i32; 4]);

impl Rotation {
    pub const IDENTITY: Self = Self([0, 0, 0, UNIT]);

    pub const fn bits(self) -> [i32; 4] {
        self.0
    }

    /// None of what does not turn, for want of any length.
    pub fn from_bits(bits: [i32; 4]) -> Option<Self> {
        let is_bounded = bits.iter().all(|part| (-UNIT..=UNIT).contains(part));
        (is_bounded && bits != [0; 4]).then(|| Self::unit(bits))
    }

    pub(crate) fn import(q: [f32; 4]) -> Result<Self, DecodeError> {
        let norm = q
            .iter()
            .map(|&x| {
                let v = f64::from(x);
                v * v
            })
            .sum::<f64>()
            .sqrt();
        if !norm.is_finite() || norm == 0.0 {
            return Err(DecodeError::InvalidFormat("degenerate rotation key"));
        }
        Ok(Self(q.map(|v| {
            (f64::from(v) * f64::from(UNIT) / norm).round() as i32
        })))
    }

    // Each input component is at most 2^30. Blend two normalized rotations at
    // a time and normalize before the next layer. Sum of squares fits in 2^62.
    fn unit(q: [i32; 4]) -> Self {
        let norm = q
            .into_iter()
            .map(|x| i64::from(x) * i64::from(x))
            .sum::<i64>();
        let length = norm.isqrt();
        debug_assert!(length > 0);
        Self(q.map(|x| ((i64::from(x) << 30) / length) as i32))
    }

    pub fn blend(self, other: Self, w: Weight) -> Self {
        if w == Weight::ZERO || self == other {
            return self;
        }
        if w == Weight::ONE {
            return other;
        }
        let dot = self
            .0
            .into_iter()
            .zip(other.0)
            .map(|(a, b)| i64::from(a) * i64::from(b))
            .sum::<i64>();
        let sign = if dot < 0 { -1 } else { 1 };
        Self::unit(std::array::from_fn(|i| {
            lerp(self.0[i], sign * other.0[i], w)
        }))
    }

    pub fn conjugate(self) -> Self {
        let [x, y, z, w] = self.0;
        Self([-x, -y, -z, w])
    }

    pub fn compose(self, other: Self) -> Self {
        if other == Self::IDENTITY {
            return self;
        }
        let [x, y, z, w] = self.0.map(i64::from);
        let [a, b, c, d] = other.0.map(i64::from);
        Self::unit(
            [
                w * a + x * d + y * c - z * b,
                w * b + y * d + z * a - x * c,
                w * c + z * d + x * b - y * a,
                w * d - x * a - y * b - z * c,
            ]
            .map(|v| (v >> 30) as i32),
        )
    }
}

/// Uniform Q16.16 scale and signed local inches with 16 fractional bits.
/// Build 6997 has local translation keys exceeding 47,000 inches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BonePose {
    pub translation: [i64; 3],
    pub rotation: Rotation,
    pub scale: i32,
}

impl BonePose {
    /// A move and a turn without a change in size.
    pub(crate) fn rigid(translation: [f32; 3], rotation: [f32; 4]) -> Result<Self, DecodeError> {
        Ok(Self {
            translation: position(translation)?,
            rotation: Rotation::import(rotation)?,
            scale: SCALE,
        })
    }

    /// Where what is at `translation` comes to by this move and turn.
    fn carry(self, translation: [i64; 3]) -> [i64; 3] {
        // Sums and products of f64 are the same on all machines.
        let [x, y, z, w] = self
            .rotation
            .0
            .map(|part| f64::from(part) / f64::from(UNIT));
        let [a, b, c] = translation.map(|part| part as f64);
        let [d, e, f] = [y * c - z * b, z * a - x * c, x * b - y * a].map(|part| part * 2.0);
        let turned = [
            a + w * d + y * f - z * e,
            b + w * e + z * d - x * f,
            c + w * f + x * e - y * d,
        ];
        std::array::from_fn(|axis| {
            self.translation[axis].saturating_add(turned[axis].round() as i64)
        })
    }

    /// `pose` after this move and turn.
    pub(crate) fn before(self, pose: Self) -> Self {
        Self {
            translation: self.carry(pose.translation),
            rotation: self.rotation.compose(pose.rotation),
            scale: pose.scale,
        }
    }

    pub const IDENTITY: Self = Self {
        translation: [0; 3],
        rotation: Rotation::IDENTITY,
        scale: SCALE,
    };

    pub fn blend(self, other: Self, w: Weight) -> Self {
        if w == Weight::ONE {
            return other;
        }
        if w == Weight::ZERO {
            return self;
        }
        Self {
            translation: std::array::from_fn(|i| {
                lerp_position(self.translation[i], other.translation[i], w)
            }),
            rotation: self.rotation.blend(other.rotation, w),
            scale: lerp(self.scale, other.scale, w),
        }
    }

    pub fn add_delta(self, delta: Self, w: Weight) -> Self {
        let delta = Self::IDENTITY.blend(delta, w);
        Self {
            translation: std::array::from_fn(|i| {
                self.translation[i].saturating_add(delta.translation[i])
            }),
            rotation: self.rotation.compose(delta.rotation),
            scale: self.scale.saturating_add(delta.scale.saturating_sub(SCALE)),
        }
    }
}

/// Horizontal inches per second in unsigned Q16.16.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Speed(pub u32);

#[derive(Debug, PartialEq, Eq)]
pub struct Key<T> {
    pub at: Span,
    pub value: T,
}

#[derive(Debug, PartialEq, Eq)]
pub struct BoneTrack {
    pub position: Box<[Key<[i64; 3]>]>,
    pub rotation: Box<[Key<Rotation>]>,
    pub scale: Box<[Key<i32>]>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct MorphTrack {
    pub name: String,
    /// The controller of a face it moves, as faces know theirs.
    pub(crate) control: u32,
    pub keys: Box<[Key<i32>]>,
}

fn charge(bytes: &mut usize, count: usize, stride: usize) -> Result<(), DecodeError> {
    *bytes = bytes
        .checked_sub(count.saturating_mul(stride))
        .ok_or(DecodeError::BudgetExceeded("animation track byte limit"))?;
    Ok(())
}

fn keys<const N: usize, T>(
    keys: Keys<N>,
    fps: f64,
    budget: &mut usize,
    convert: impl Fn([f32; N]) -> Result<T, DecodeError>,
) -> Result<Box<[Key<T>]>, DecodeError> {
    if keys.times.len() != keys.values.len() {
        return Err(DecodeError::InvalidFormat("mismatched animation keys"));
    }
    charge(budget, keys.times.len(), size_of::<Key<T>>())?;
    // The reader emits f32 seconds. Recover the frame before rounding to integral µs.
    let mut out = Vec::with_capacity(keys.times.len());
    for (time, value) in keys.times.into_iter().zip(keys.values) {
        let at = micros((f64::from(time) * fps).round() / fps)?;
        if out.last().is_some_and(|key: &Key<T>| key.at >= at) {
            return Err(DecodeError::InvalidFormat("non-increasing animation keys"));
        }
        out.push(Key {
            at,
            value: convert(value)?,
        });
    }
    Ok(out.into_boxed_slice())
}

pub(crate) fn position(x: [f32; 3]) -> Result<[i64; 3], DecodeError> {
    if x.iter().any(|v| !(-2147483648.0..2147483648.0).contains(v)) {
        return Err(DecodeError::InvalidFormat("invalid local translation"));
    }
    Ok(x.map(|v| (f64::from(v) * 65536.0).round() as i64))
}

fn lerp_position(a: i64, b: i64, w: Weight) -> i64 {
    let delta = i128::from(b) - i128::from(a);
    (i128::from(a) + ((delta * i128::from(w.bits())) >> 16)) as i64
}

fn speed(tracks: &SourceTracks, fps: f64) -> Option<Speed> {
    let movement = tracks.movements.last()?;
    let [x, y, _] = movement.position.map(f64::from);
    let speed = ((x * x + y * y).sqrt() * fps * 65536.0 / movement.end_frame as f64).round();
    (1.0..=f64::from(u32::MAX))
        .contains(&speed)
        .then_some(Speed(speed as u32))
}

impl Clip {
    pub(crate) fn decode(
        info: &mut AnimationInfo,
        tracks: SourceTracks,
        budget: &mut usize,
    ) -> Result<Self, DecodeError> {
        let fps = f64::from(info.fps);
        let ground_speed = speed(&tracks, fps);
        charge(budget, tracks.bones.len(), size_of::<BoneTrack>())?;
        let bones = tracks
            .bones
            .into_iter()
            .map(|b| {
                Ok(BoneTrack {
                    position: keys(b.translation, fps, budget, position)?,
                    rotation: keys(b.rotation, fps, budget, Rotation::import)?,
                    scale: keys(
                        b.scale,
                        fps,
                        budget,
                        |[s, _, _]| Ok(PoseValue::import(s)?.0),
                    )?,
                })
            })
            .collect::<Result<_, DecodeError>>()?;
        charge(budget, tracks.morphs.len(), size_of::<MorphTrack>())?;
        let morphs = tracks
            .morphs
            .into_iter()
            .map(|m| {
                charge(budget, m.name.len(), 1)?;
                Ok(MorphTrack {
                    control: heatel::sound::token(&m.name),
                    name: m.name,
                    keys: keys(m.keys, fps, budget, |[x]| Ok(PoseValue::import(x)?.0))?,
                })
            })
            .collect::<Result<_, DecodeError>>()?;
        let frame_time = |n: u32| micros(f64::from(n) / fps);
        let markers = info
            .events
            .drain(..)
            .map(|event| {
                let suppress_constant = match &event.data {
                    heatel::anim::EventData::Other(Some(data))
                        if event.name == "AE_DOTA_SUPPRESS_CONSTANT_LAYER" =>
                    {
                        Some(
                            data.get("suppress")
                                .and_then(heatel::kv3::Value::as_bool)
                                .ok_or(DecodeError::InvalidFormat(
                                    "missing constant-layer suppression flag",
                                ))?,
                        )
                    }
                    _ => None,
                };
                Ok(crate::Marker {
                    suppress_constant,
                    at: frame_time(event.frame)?,
                    end: event.end_frame.map(frame_time).transpose()?,
                    event,
                })
            })
            .collect::<Result<_, DecodeError>>()?;
        Ok(Self {
            name: std::mem::take(&mut info.name),
            frames: info.frames,
            flags: info.flags,
            duration: frame_time(info.frames.saturating_sub(1))?,
            markers,
            bones,
            morphs,
            ground_speed,
        })
    }

    /// Has what it plays start from bones that have been moved. A clip that adds to another one
    /// adds as much as before.
    pub(crate) fn carry(&mut self, moves: &[(usize, BonePose)]) {
        if self.flags.additive || self.flags.delta {
            return;
        }
        for &(bone, moved) in moves {
            if let Some(track) = self.bones.get_mut(bone) {
                track.carry(moved);
            }
        }
    }

    pub fn walk_rate(&self, observed: Speed) -> Option<Rate> {
        Some(Rate {
            clip: observed.0,
            game: NonZeroU32::new(self.ground_speed?.0)?,
        })
    }

    pub fn sample(&self, bone: BoneId, cycle: Cycle, base: BonePose) -> Option<BonePose> {
        let time = cycle.at(self.duration);
        Some(self.bones.get(bone.index())?.sample(time, base))
    }
}

impl Cycle {
    pub fn at(self, duration: Span) -> Span {
        Span(((self.bits() * u64::from(duration.0) + (1 << 31)) >> 32) as u32)
    }
}

impl BoneTrack {
    fn carry(&mut self, moved: BonePose) {
        for key in &mut self.position {
            key.value = moved.carry(key.value);
        }
        for key in &mut self.rotation {
            key.value = moved.rotation.compose(key.value);
        }
    }

    pub fn sample(&self, time: Span, base: BonePose) -> BonePose {
        BonePose {
            translation: sample(&self.position, time, base.translation, |a, b, w| {
                std::array::from_fn(|i| lerp_position(a[i], b[i], w))
            }),
            rotation: sample(&self.rotation, time, base.rotation, Rotation::blend),
            scale: sample(&self.scale, time, base.scale, lerp),
        }
    }
}

impl MorphTrack {
    pub fn sample(&self, time: Span) -> PoseValue {
        PoseValue(sample(&self.keys, time, 0, lerp))
    }
}

fn sample<T: Copy>(keys: &[Key<T>], time: Span, base: T, blend: impl Fn(T, T, Weight) -> T) -> T {
    let Some(first) = keys.first() else {
        return base;
    };
    if time <= first.at {
        return first.value;
    }
    let last = &keys[keys.len() - 1];
    if time >= last.at {
        return last.value;
    }
    let high = keys.partition_point(|key| key.at < time);
    let b = &keys[high];
    if b.at == time {
        return b.value;
    }
    let a = &keys[high - 1];
    let weight = Weight::ratio(u64::from(time.0 - a.at.0), u64::from(b.at.0 - a.at.0));
    blend(a.value, b.value, weight)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antipodes_half_turns_and_zero_norm_are_bounded() {
        let half = Weight::from_bits(32768).unwrap();
        assert_eq!(
            Rotation::IDENTITY.blend(Rotation([0, 0, 0, -UNIT]), half),
            Rotation::IDENTITY
        );
        let x = Rotation([UNIT, 0, 0, 0]);
        let mixed = x.blend(Rotation::IDENTITY, half);
        assert_eq!(mixed.bits()[0], mixed.bits()[3]);
        assert_eq!(x.compose(x), Rotation([0, 0, 0, -UNIT]));
        assert_eq!(
            Rotation::import([0.0; 4]),
            Err(DecodeError::InvalidFormat("degenerate rotation key"))
        );
        assert_eq!(lerp(i32::MIN, i32::MAX, half), -1);
    }
}
