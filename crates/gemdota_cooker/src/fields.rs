use crate::{Error, Result};
use heatel::kv3::Value;

pub(super) trait Fields {
    fn rows(&self, key: &str) -> &[Value];
    fn text(&self, key: &str) -> Option<&str>;
    fn index(&self, key: &str) -> Option<usize>;
    fn number(&self, key: &'static str) -> Result<usize>;
    fn scalar(&self, key: &str) -> Option<f32>;
    fn vector<const N: usize>(&self, key: &'static str) -> Result<[f32; N]>;
}

impl Fields for Value {
    fn rows(&self, key: &str) -> &[Value] {
        self.get(key).map_or(&[], Value::slice)
    }
    fn text(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Value::as_str)
    }
    fn index(&self, key: &str) -> Option<usize> {
        self.get(key).and_then(Value::as_usize)
    }
    fn number(&self, key: &'static str) -> Result<usize> {
        self.index(key).ok_or(Error::Invalid(key))
    }
    fn scalar(&self, key: &str) -> Option<f32> {
        self.get(key).and_then(Value::finite_f32)
    }
    fn vector<const N: usize>(&self, key: &'static str) -> Result<[f32; N]> {
        self.get(key)
            .and_then(Value::f32_array)
            .ok_or(Error::Invalid(key))
    }
}

/// Convert authored binary32 values once. Round to nearest, ties away from
/// zero. No platform math, intermediate float rounding or saturating casts.
pub(super) fn fixed(value: f32, fractional: u8) -> Result<i32> {
    i32::try_from(wide(value, fractional)?).map_err(|_| Error::Invalid("fixed-point range"))
}

pub(super) fn wide(value: f32, fractional: u8) -> Result<i64> {
    let raw = value.to_bits();
    let shift = ((raw >> 23) & 255) as i32 - 150 + i32::from(fractional);
    let mantissa = i64::from((raw & 0x7f_ffff) | 0x80_0000);
    let magnitude = match shift {
        ..=-25 => 0,
        -24..=-1 => (mantissa + (1 << (-shift - 1))) >> -shift,
        0..=39 => mantissa << shift,
        _ => return Err(Error::Invalid("fixed-point range")),
    };
    Ok(if raw >> 31 == 0 {
        magnitude
    } else {
        -magnitude
    })
}

pub(super) fn position([x, y, z]: [f32; 3]) -> Result<[i32; 3]> {
    Ok([fixed(x, 16)?, fixed(y, 16)?, fixed(z, 16)?])
}
