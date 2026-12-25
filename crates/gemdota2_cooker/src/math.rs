//! Shared deterministic (`libm`-only) cook-time math, sRGB conversion, and entity helpers.
use heatel::world::{EntityLump, PlacementSource};

pub(super) const INV_255: f64 = 0.003_921_568_627_450_98;
pub(super) const INV_12_92: f64 = 0.077_399_380_804_953_56;
pub(super) const INV_1_055: f64 = 0.947_867_298_578_199_1;
pub(super) const BIAS_1_055: f64 = 0.052_132_701_421_800_95;

#[inline]
pub(super) fn fadd(a: f64, b: f64) -> f64 {
    libm::fma(1.0, a, b)
}

#[inline]
pub(super) fn fneg(a: f64) -> f64 {
    if a == 0.0 {
        0.0
    } else {
        f64::from_bits(a.to_bits() ^ (1_u64 << 63))
    }
}

#[inline]
pub(super) fn fsub(a: f64, b: f64) -> f64 {
    libm::fma(1.0, a, fneg(b))
}

#[inline]
pub(super) fn fmul(a: f64, b: f64) -> f64 {
    libm::fma(a, b, 0.0)
}

#[inline]
pub(super) fn fdiv(a: f64, b: f64) -> f64 {
    let inv = libm::copysign(libm::pow(libm::fabs(b), -1.0), b);
    libm::fma(a, inv, 0.0)
}

#[inline]
pub(super) fn mix(a: f64, b: f64, t: f64) -> f64 {
    libm::fma(fsub(b, a), t, a)
}

/// `v` turned by the quaternion `q`.
pub(super) fn rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let [x, y, z, w] = q.map(f64::from);
    let [vx, vy, vz] = v.map(f64::from);
    let tx = fmul(2.0, fsub(fmul(y, vz), fmul(z, vy)));
    let ty = fmul(2.0, fsub(fmul(z, vx), fmul(x, vz)));
    let tz = fmul(2.0, fsub(fmul(x, vy), fmul(y, vx)));
    [
        fadd(fadd(vx, fmul(w, tx)), fsub(fmul(y, tz), fmul(z, ty))) as f32,
        fadd(fadd(vy, fmul(w, ty)), fsub(fmul(z, tx), fmul(x, tz))) as f32,
        fadd(fadd(vz, fmul(w, tz)), fsub(fmul(x, ty), fmul(y, tx))) as f32,
    ]
}

/// Exact IEC 61966-2-1 sRGB `[0, ∞)` to linear transfer (`libm`-only).
pub(super) fn srgb_to_linear(v: f64) -> f64 {
    if !v.is_finite() || v <= 0.0 {
        return 0.0;
    }
    if v <= 0.04045 {
        fmul(v, INV_12_92)
    } else {
        libm::pow(libm::fma(v, INV_1_055, BIAS_1_055), 2.4)
    }
}

/// Convert an sRGB `[0, 255]` channel to linear light.
pub(super) fn srgb_channel_to_linear(c_255: f64) -> f64 {
    if !c_255.is_finite() || c_255 <= 0.0 {
        return 0.0;
    }
    srgb_to_linear(fmul(c_255, INV_255))
}

/// Linearize an sRGB `[0, 255]` RGB triple and multiply by a non-negative scalar.
pub(super) fn linear_rgb(color: [f64; 3], scale: f64) -> [f32; 3] {
    let s = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        0.0
    };
    color.map(|c| fmul(srgb_channel_to_linear(c), s) as f32)
}

/// Normalize an RGB `[0, 255]` triple to `[0, 1]` without gamma transfer.
pub(super) fn normalize_255(color: [f64; 3]) -> [f32; 3] {
    color.map(|c| {
        if c.is_finite() && c > 0.0 {
            fmul(c, INV_255) as f32
        } else {
            0.0
        }
    })
}

/// Read an entity placement's `body` mesh-group selector index when present.
pub(super) fn entity_body(lumps: &[EntityLump], source: PlacementSource) -> Option<u64> {
    let PlacementSource::Entity { lump, entity } = source else {
        return None;
    };
    let value = lumps.get(lump)?.entities.get(entity)?.get("body")?;
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}
