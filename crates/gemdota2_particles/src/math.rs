use glam::{Quat, Vec3};

pub(crate) struct SplitMix64(u64);

impl SplitMix64 {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        mix(self.0)
    }

    pub(crate) fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 * (1.0 / 16_777_216.0)
    }

    pub(crate) fn range(&mut self, range: [f32; 2]) -> f32 {
        lerp(range, self.unit())
    }

    pub(crate) fn sequence(&mut self, [first, last]: [u32; 2]) -> u32 {
        let low = first.min(last);
        let span = u64::from(first.max(last) - low) + 1;
        low + (((self.next() >> 32) * span) >> 32) as u32
    }
}

fn mix(mut word: u64) -> u64 {
    word = (word ^ (word >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    word = (word ^ (word >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    word ^ (word >> 31)
}

// The random parameters of an operator are fixed for a particle and independent of update count.
pub(crate) fn particle_random(seed: u64, id: u64, operator: usize) -> SplitMix64 {
    SplitMix64::new(mix(mix(seed.wrapping_add(1)) ^ id) ^ mix(operator as u64 + 1))
}

/// `fraction` eased in and out: the curve every fade of the game follows.
pub(crate) fn smoothstep(fraction: f32) -> f32 {
    fraction * fraction * (3.0 - 2.0 * fraction)
}

pub(crate) fn nonnegative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

pub(crate) fn lerp([start, end]: [f32; 2], fraction: f32) -> f32 {
    if fraction == 0.0 {
        return start;
    }
    if fraction == 1.0 {
        return end;
    }
    // Match the shader's two rounded binary32 operations in exact render runs.
    #[cfg(feature = "deterministic-render")]
    {
        start + (end - start) * fraction
    }
    #[cfg(not(feature = "deterministic-render"))]
    {
        (f64::from(start) + (f64::from(end) - f64::from(start)) * f64::from(fraction)) as f32
    }
}

pub(crate) fn lerp_vec(start: Vec3, end: Vec3, fraction: f32) -> Vec3 {
    Vec3::new(
        lerp([start.x, end.x], fraction),
        lerp([start.y, end.y], fraction),
        lerp([start.z, end.z], fraction),
    )
}

pub(crate) fn fraction(value: f32, [start, end]: [f32; 2]) -> f32 {
    if start == end {
        return f32::from(value >= end);
    }
    let ratio = (f64::from(value) - f64::from(start)) / (f64::from(end) - f64::from(start));
    if ratio.is_nan() {
        0.0
    } else {
        ratio.clamp(0.0, 1.0) as f32
    }
}

pub(crate) fn sample_box(rng: &mut SplitMix64, min: Vec3, max: Vec3) -> Vec3 {
    Vec3::new(
        rng.range([min.x, max.x]),
        rng.range([min.y, max.y]),
        rng.range([min.z, max.z]),
    )
}

pub(crate) fn length_squared(vector: Vec3) -> f64 {
    let [x, y, z] = vector.to_array().map(f64::from);
    (x * x + y * y) + z * z
}

/// Shared with the per-row shader. Round at each component operation in
/// deterministic render mode. Keep the wider host path for offline evaluation.
pub(crate) fn radial_length(v: Vec3) -> f32 {
    if cfg!(feature = "deterministic-render") {
        v.length()
    } else {
        length_squared(v).sqrt() as f32
    }
}

pub(crate) fn radial_normal(v: Vec3) -> Vec3 {
    if !cfg!(feature = "deterministic-render") {
        return normalize(v);
    }
    let len = v.length();
    if len > 0. && len.is_finite() {
        v * len.recip()
    } else {
        Vec3::ZERO
    }
}

pub(crate) fn attraction(reach: f32, falloff: f32) -> f32 {
    if cfg!(feature = "deterministic-render") {
        let weight = match falloff.abs() {
            0. => return 1.,
            0.125 => reach.sqrt().sqrt().sqrt(),
            0.25 => reach.sqrt().sqrt(),
            0.5 => reach.sqrt(),
            1. => reach,
            2. => reach * reach,
            _ => return power(reach, -falloff),
        };
        return if falloff > 0. { weight.recip() } else { weight };
    }
    power(reach, -falloff)
}

pub(crate) fn device_fraction(d: f32, [a, b]: [f32; 2]) -> f32 {
    if cfg!(feature = "deterministic-render") && a != b {
        ((d - a) / (b - a)).clamp(0., 1.)
    } else {
        fraction(d, [a, b])
    }
}

pub(crate) fn radial_fraction(offset: Vec3, bounds: [f32; 2]) -> (f32, f32) {
    let [near, far] = bounds;
    if cfg!(feature = "deterministic-render") {
        let d = offset.length_squared();
        (d, device_fraction(d, [near, far]))
    } else {
        let d = length_squared(offset) as f32;
        (d, fraction(d, bounds))
    }
}

/// A colour with its hue turned by degrees, and its saturation and lightness moved within 0..=1.
pub(crate) fn shift_color(color: Vec3, [hue, saturation, lightness]: [f32; 3]) -> Vec3 {
    let (high, low) = (color.max_element(), color.min_element());
    let (span, middle) = (high - low, (high + low) * 0.5);
    let sixth = if span <= 0.0 {
        0.0
    } else if high == color.x {
        (color.y - color.z) / span
    } else if high == color.y {
        (color.z - color.x) / span + 2.0
    } else {
        (color.x - color.y) / span + 4.0
    };
    let room = 1.0 - (2.0 * middle - 1.0).abs();
    let held = if room > 0.0 { span / room } else { 0.0 };
    let hue = (sixth + hue / 60.0).rem_euclid(6.0);
    let saturation = (held + saturation).clamp(0.0, 1.0);
    let lightness = (middle + lightness).clamp(0.0, 1.0);
    let reach = saturation * lightness.min(1.0 - lightness);
    let channel = |turn: f32| {
        let along = (turn + hue * 2.0).rem_euclid(12.0);
        lightness - reach * (along - 3.0).min(9.0 - along).clamp(-1.0, 1.0)
    };
    Vec3::new(channel(0.0), channel(8.0), channel(4.0))
}

pub(crate) fn normalize(vector: Vec3) -> Vec3 {
    let length = length_squared(vector).sqrt();
    if length.is_finite() && length > 0.0 {
        Vec3::from_array(
            vector
                .to_array()
                .map(|component| (f64::from(component) / length) as f32),
        )
    } else {
        Vec3::ZERO
    }
}

// Use the same scalar quaternion operations on both targets, including the sum order.
pub(crate) fn normalize_orientation(orientation: Quat) -> Quat {
    let [x, y, z, w] = orientation.to_array().map(f64::from);
    let length = ((x * x + y * y) + (z * z + w * w)).sqrt();
    if length.is_finite() && length > 0.0 {
        Quat::from_array([x, y, z, w].map(|component| (component / length) as f32))
    } else {
        Quat::IDENTITY
    }
}

pub(crate) fn rotate(orientation: Quat, vector: Vec3) -> Vec3 {
    let [x, y, z, w] = orientation.to_array();
    let imaginary = Vec3::new(x, y, z);
    let cross = imaginary.cross(vector) * 2.0;
    (vector + cross * w) + imaginary.cross(cross)
}

/// The turn of `angle` radians about a unit `axis`.
#[must_use]
pub fn turn_about(axis: Vec3, angle: f32) -> Quat {
    let cycles = f64::from(angle) * 0.5 / std::f64::consts::TAU;
    let (sine, cosine) = (sine_cycles(cycles), sine_cycles(cycles + 0.25));
    Quat::from_xyzw(axis.x * sine, axis.y * sine, axis.z * sine, cosine)
}

/// The turn of source angles in radians: a roll about X, then a pitch about Y, then a yaw about Z.
#[must_use]
pub fn turn_by([pitch, yaw, roll]: [f32; 3]) -> Quat {
    turn_about(Vec3::Z, yaw) * turn_about(Vec3::Y, pitch) * turn_about(Vec3::X, roll)
}

/// The turn that points X along `direction` and keeps Y level.
#[must_use]
pub fn turn_toward(direction: Vec3) -> Quat {
    let level = libm::hypotf(direction.x, direction.y);
    let yaw = if level > 1e-6 {
        atan2(direction.y, direction.x)
    } else {
        0.0
    };
    turn_by([atan2(-direction.z, level), yaw, 0.0])
}

pub(crate) fn sine_cycles(cycles: f64) -> f32 {
    libm::sin(cycles * std::f64::consts::TAU) as f32
}

pub(crate) fn power(base: f32, exponent: f32) -> f32 {
    libm::powf(base, exponent)
}

/// The octant reduction bounds the polynomial argument by tan(pi/8).
/// Use the same coefficients and operation order for shader facing angles.
pub(crate) fn facing(y: f32, x: f32) -> f32 {
    if !cfg!(feature = "deterministic-render") {
        return atan2(y, x);
    }
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};
    let (u, v) = (x.abs(), y.abs());
    let r = u.min(v) / u.max(v);
    let reduce = r > 0.414_213_57;
    let t = if reduce { (r - 1.) / (r + 1.) } else { r };
    let z = -(t * t);
    let mut acc = 1. / 19.;
    for n in (0..9).rev() {
        acc = 1. / (2 * n + 1) as f32 + acc * z;
    }
    let mut angle = t * acc;
    if reduce {
        angle += FRAC_PI_4;
    }
    if v > u {
        angle = FRAC_PI_2 - angle;
    }
    if x < 0. {
        angle = PI - angle;
    }
    angle.copysign(y)
}

pub(crate) fn atan2(y: f32, x: f32) -> f32 {
    libm::atan2f(y, x)
}

/// Smooth value noise at a point of space and time, in 0..1, from an integer lattice hash: the
/// same on every target and for every seed.
pub(crate) fn value_noise(seed: u64, point: [f32; 4]) -> f32 {
    let floors = point.map(|component| f64::from(component).floor());
    let fractions = [0, 1, 2, 3].map(|axis| {
        let share = f64::from(point[axis]) - floors[axis];
        share * share * (3.0 - 2.0 * share)
    });
    let corner = |bits: usize| -> f64 {
        let mut word = seed;
        for (axis, floor) in floors.iter().enumerate() {
            let lattice = (*floor as i64).wrapping_add(((bits >> axis) & 1) as i64);
            word = mix(word ^ (lattice as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        }
        (word >> 40) as f64 / 16_777_216.0
    };
    let mut values = [0.0_f64; 16];
    for (bits, value) in values.iter_mut().enumerate() {
        *value = corner(bits);
    }
    let mut width = 16;
    for axis in (0..4).rev() {
        width /= 2;
        for index in 0..width {
            values[index] =
                values[index] + (values[index + width] - values[index]) * fractions[axis];
        }
    }
    values[0] as f32
}

/// Noise as build 7029 has it, whose values are hashed onto an integer lattice and blended evenly
/// between its points: how far it stands between its two ends, from 0 to 1. `absolute` folds it
/// about its middle, and `inverted` turns it over. Nothing seeds it.
pub(crate) fn lattice_noise(point: Vec3, absolute: bool, inverted: bool) -> f32 {
    let mut noise = signed_lattice_noise(point);
    if absolute {
        noise = noise.abs();
    }
    if inverted {
        noise = 1.0 - noise;
    }
    if absolute { noise } else { (noise + 1.0) / 2.0 }
}

/// The same from -1 to 1, before it is folded or turned over.
fn signed_lattice_noise(point: Vec3) -> f32 {
    let floor = point.floor();
    let share = point - floor;
    let [x, y, z] = floor.to_array().map(|component| component as i32);
    let edge = |y, z| {
        let ends = [x, x.wrapping_add(1)].map(|x| lattice_value([x, y, z]));
        lerp(ends, share.x)
    };
    let face = |z| lerp([edge(y, z), edge(y.wrapping_add(1), z)], share.y);
    lerp([face(z), face(z.wrapping_add(1))], share.z) * 2.0 - 1.0
}

/// The value of a point of that lattice, in 0..1: MurmurHash3's mixing on 31 bits.
fn lattice_value([x, y, z]: [i32; 3]) -> f32 {
    let key = x.wrapping_add(y << 10).wrapping_add(z << 20);
    let word = key.wrapping_mul(0x4c9e_2d51) & i32::MAX;
    let word = word.rotate_left(15).wrapping_mul(0x1b87_3593) & i32::MAX;
    let hash = word
        .rotate_left(13)
        .wrapping_mul(5)
        .wrapping_sub(0x19ab_949c);
    let hash = (hash ^ (hash >> 16)) & i32::MAX;
    let hash = hash.wrapping_mul(0x04b2_ae35);
    ((hash ^ (hash >> 16)) & 0xffff) as f32 / 65_536.0
}

/// Scalar operator on the same 64-bit lattice as value_noise. Match the
/// shader's binary32 interpolation when exact rendering is selected.
pub(crate) fn scalar_noise(seed: u64, p: [f32; 4]) -> f32 {
    if !cfg!(feature = "deterministic-render") {
        return value_noise(seed, p);
    }
    let base = p.map(f32::floor);
    let mut samples = [0.; 16];
    for (i, value) in samples.iter_mut().enumerate() {
        let mut key = seed;
        for (axis, floor) in base.iter().enumerate() {
            let cell = (*floor as i64).wrapping_add(((i >> axis) & 1) as i64);
            key = mix(key ^ (cell as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        }
        *value = (key >> 40) as f32 * (1. / 16777216.);
    }
    for axis in (0..4).rev() {
        let t = smoothstep(p[axis] - base[axis]);
        let width = 1 << axis;
        for j in 0..width {
            samples[j] = lerp([samples[j], samples[j + width]], t);
        }
    }
    samples[0]
}

/// Three decorrelated signed noise channels. The gradient of each trilinear
/// smoothstep patch gives its curl without a frame- or scale-dependent epsilon.
pub(crate) fn field_noise(seed: u64, p: Vec3, curl: bool) -> Vec3 {
    let cell = p.floor();
    let u = p - cell;
    let s = u * u * (Vec3::splat(3.) - 2. * u);
    let slope = 6. * u * (Vec3::ONE - u);
    let mut result = Vec3::ZERO;
    for corner in 0..8 {
        let sign = Vec3::new(
            (corner & 1) as f32,
            ((corner >> 1) & 1) as f32,
            ((corner >> 2) & 1) as f32,
        );
        let value = cell_vector(seed, cell + sign) * 2. - Vec3::ONE;
        let w = Vec3::ONE - (sign - s).abs();
        if curl {
            let grad = slope * (2. * sign - Vec3::ONE) * Vec3::new(w.y * w.z, w.z * w.x, w.x * w.y);
            result += grad.cross(value);
        } else {
            result += value * (w.x * w.y * w.z);
        }
    }
    result
}

fn cell_vector(seed: u64, cell: Vec3) -> Vec3 {
    let mut key = seed;
    for value in cell.to_array() {
        key = mix(key ^ (value as i64 as u64));
    }
    let mut rng = SplitMix64::new(key);
    Vec3::new(rng.unit(), rng.unit(), rng.unit())
}

pub(crate) fn worley(seed: u64, p: Vec3, jitter: f32) -> Vec3 {
    let cell = p.floor();
    let mut nearest = Vec3::splat(f32::MAX);
    for z in -1..=1 {
        for y in -1..=1 {
            for x in -1..=1 {
                let corner = cell + Vec3::new(x as f32, y as f32, z as f32);
                let delta = corner - p + cell_vector(seed, corner) * jitter.clamp(0., 1.);
                if delta.length_squared() < nearest.length_squared() {
                    nearest = delta;
                }
            }
        }
    }
    nearest
}

/// Four-dimensional smooth value noise for the vector operator. Q0.16
/// weights keep the interpolation identical in Rust and WGSL. Convex sums
/// of two 16-bit channels fit an unsigned word, even on the GPU.
pub(crate) fn vector_noise(seed: u32, point: Vec3, time: f32) -> Vec3 {
    let p = [point.x, point.y, point.z, time];
    let cell = p.map(|x| x.floor() as i32 as u32);
    let weights = p.map(|x| {
        let w = ((x - x.floor()) * 65536.) as u32;
        let square = w.wrapping_mul(w) >> 16;
        if w == 65536 {
            65536
        } else {
            3 * square - 2 * ((square * w) >> 16)
        }
    });
    let mut values = [[0u32; 3]; 16];
    for (index, value) in values.iter_mut().enumerate() {
        let mut h = seed;
        for (axis, base) in cell.iter().enumerate() {
            let coordinate = base.wrapping_add((index as u32 >> axis) & 1);
            h = (h ^ coordinate).wrapping_mul(0x01000193);
        }
        let hash = |salt: u32| {
            let mut bits = h ^ salt;
            bits = (bits ^ (bits >> 16)).wrapping_mul(0x7feb352d);
            bits = (bits ^ (bits >> 15)).wrapping_mul(0x846ca68b);
            (bits ^ (bits >> 16)) >> 16
        };
        *value = [hash(1), hash(2), hash(3)];
    }
    for (axis, t) in weights.into_iter().enumerate().rev() {
        for index in 0..1 << axis {
            values[index] = std::array::from_fn(|k| {
                (values[index][k] * (65536 - t) + values[index + (1 << axis)][k] * t) >> 16
            });
        }
    }
    Vec3::from_array(values[0].map(|v| v as f32)) * (1. / 65536.)
}
