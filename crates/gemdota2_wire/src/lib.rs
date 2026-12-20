//! Canonical little-endian wire codec with shared remaining-bytes and heap allocation budgets.
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

use std::{collections::BTreeMap, fmt, sync::Arc};

/// Wire decoding failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireError {
    Invalid(&'static str),
    Limit(&'static str),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(what) => write!(f, "invalid {what}"),
            Self::Limit(what) => write!(f, "exceeded {what} limit"),
        }
    }
}

impl std::error::Error for WireError {}

pub type Result<T> = std::result::Result<T, WireError>;

pub struct Reader<'a> {
    rest: &'a [u8],
    budget: usize,
    depth: u8,
}

impl<'a> Reader<'a> {
    #[must_use]
    pub fn new(rest: &'a [u8], budget: usize) -> Self {
        Self {
            rest,
            budget,
            depth: 0,
        }
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (bytes, rest) = self
            .rest
            .split_at_checked(n)
            .ok_or(WireError::Invalid("truncated field"))?;
        self.rest = rest;
        Ok(bytes)
    }

    /// Charge `count * size_of::<T>()` against the heap budget after verifying `count` cannot
    /// exceed the remaining wire bytes (every non-empty encoded element takes at least 1 byte).
    pub fn reserve<T>(&mut self, count: usize) -> Result<()> {
        if count > self.rest.len() {
            return Err(WireError::Invalid("collection length"));
        }
        let size = count
            .checked_mul(size_of::<T>())
            .ok_or(WireError::Limit("allocation"))?;
        self.budget = self
            .budget
            .checked_sub(size)
            .ok_or(WireError::Limit("allocation"))?;
        Ok(())
    }

    /// Guard bounded recursive decoding against stack overflow.
    pub fn with_depth<T>(
        &mut self,
        max_depth: u8,
        f: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        if self.depth >= max_depth {
            return Err(WireError::Limit("nesting depth"));
        }
        self.depth += 1;
        let out = f(self);
        self.depth -= 1;
        out
    }

    #[must_use]
    pub fn remaining(&self) -> usize {
        self.rest.len()
    }

    #[must_use]
    pub fn remaining_budget(&self) -> usize {
        self.budget
    }

    pub fn end(self) -> Result<()> {
        if !self.rest.is_empty() {
            return Err(WireError::Invalid("trailing bytes"));
        }
        Ok(())
    }
}

pub trait Wire: Sized {
    fn write(&self, out: &mut Vec<u8>);
    fn read(input: &mut Reader<'_>) -> Result<Self>;

    fn write_slice(values: &[Self], out: &mut Vec<u8>) {
        for value in values {
            value.write(out);
        }
    }

    fn read_vec(input: &mut Reader<'_>, n: usize) -> Result<Vec<Self>> {
        let mut values = Vec::new();
        values
            .try_reserve_exact(n)
            .map_err(|_| WireError::Limit("allocation"))?;
        for _ in 0..n {
            values.push(Self::read(input)?);
        }
        Ok(values)
    }
}

pub fn write_str(s: &str, out: &mut Vec<u8>) {
    u32::try_from(s.len())
        .expect("wire string length fits u32")
        .write(out);
    out.extend_from_slice(s.as_bytes());
}

pub fn write_index(v: usize, out: &mut Vec<u8>) {
    u32::try_from(v).expect("wire index fits u32").write(out);
}

pub fn read_index(input: &mut Reader<'_>) -> Result<usize> {
    Ok(u32::read(input)? as usize)
}

macro_rules! numbers {
    ($($t:ty),+) => {
        $(impl Wire for $t {
            fn write(&self, out: &mut Vec<u8>) { out.extend(self.to_le_bytes()); }
            fn read(input: &mut Reader<'_>) -> Result<Self> {
                Ok(Self::from_le_bytes(input.take(size_of::<Self>())?.try_into().expect("fixed width")))
            }
        })+
    };
}
numbers!(u16, i16, u32, i32, u64, i64, f32);

impl Wire for u8 {
    fn write(&self, out: &mut Vec<u8>) {
        out.push(*self);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        Ok(input.take(1)?[0])
    }
    fn write_slice(values: &[Self], out: &mut Vec<u8>) {
        out.extend_from_slice(values);
    }
    fn read_vec(input: &mut Reader<'_>, n: usize) -> Result<Vec<Self>> {
        Ok(input.take(n)?.to_vec())
    }
}

impl Wire for bool {
    fn write(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        match u8::read(input)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(WireError::Invalid("boolean")),
        }
    }
}

impl<A: Wire, B: Wire> Wire for (A, B) {
    fn write(&self, out: &mut Vec<u8>) {
        self.0.write(out);
        self.1.write(out);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        Ok((A::read(input)?, B::read(input)?))
    }
}

impl<T: Wire + Default + Copy, const N: usize> Wire for [T; N] {
    fn write(&self, out: &mut Vec<u8>) {
        T::write_slice(self, out);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        let mut values = [T::default(); N];
        for value in &mut values {
            *value = T::read(input)?;
        }
        Ok(values)
    }
}

impl<T: Wire> Wire for Option<T> {
    fn write(&self, out: &mut Vec<u8>) {
        self.is_some().write(out);
        if let Some(value) = self {
            value.write(out);
        }
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        bool::read(input)?.then(|| T::read(input)).transpose()
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn write(&self, out: &mut Vec<u8>) {
        u32::try_from(self.len())
            .expect("wire vec length fits u32")
            .write(out);
        T::write_slice(self, out);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        let n = u32::read(input)? as usize;
        input.reserve::<T>(n)?;
        T::read_vec(input, n)
    }
}

impl<T: Wire> Wire for Arc<[T]> {
    fn write(&self, out: &mut Vec<u8>) {
        u32::try_from(self.len())
            .expect("wire slice length fits u32")
            .write(out);
        T::write_slice(self, out);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        Vec::<T>::read(input).map(Arc::from)
    }
}

impl<K: Wire + Ord, V: Wire> Wire for BTreeMap<K, V> {
    fn write(&self, out: &mut Vec<u8>) {
        u32::try_from(self.len())
            .expect("wire map length fits u32")
            .write(out);
        for (k, v) in self {
            k.write(out);
            v.write(out);
        }
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        let n = u32::read(input)? as usize;
        input.reserve::<(K, V)>(n)?;
        let mut map = BTreeMap::new();
        for _ in 0..n {
            let k = K::read(input)?;
            let v = V::read(input)?;
            map.insert(k, v);
        }
        Ok(map)
    }
}

impl Wire for String {
    fn write(&self, out: &mut Vec<u8>) {
        write_str(self, out);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        let n = u32::read(input)? as usize;
        if n > 1 << 16 {
            return Err(WireError::Limit("string"));
        }
        input.reserve::<u8>(n)?;
        std::str::from_utf8(input.take(n)?)
            .map(str::to_owned)
            .map_err(|_| WireError::Invalid("UTF-8"))
    }
}

impl Wire for Arc<str> {
    fn write(&self, out: &mut Vec<u8>) {
        write_str(self, out);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        String::read(input).map(Arc::from)
    }
}

/// Compile-time structural wire ABI shape digest (`const` SHA-256 over type/field/tag layout).
pub trait Shape {
    const SHAPE: [u8; 32];
}

/// Streaming `const fn` SHA-256 hasher (`#![forbid(unsafe_code)]`, architecture-independent).
#[derive(Clone, Copy)]
pub struct ShapeHasher {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_len: u64,
}

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

impl ShapeHasher {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            block: [0; 64],
            block_len: 0,
            total_len: 0,
        }
    }

    const fn compress(mut self) -> Self {
        let mut w = [0u32; 64];
        let mut i = 0;
        while i < 16 {
            let b = i * 4;
            w[i] = u32::from_be_bytes([
                self.block[b],
                self.block[b + 1],
                self.block[b + 2],
                self.block[b + 3],
            ]);
            i += 1;
        }
        while i < 64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
            i += 1;
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        let mut r = 0;
        while r < 64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[r])
                .wrapping_add(w[r]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
            r += 1;
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
        self.block_len = 0;
        self
    }

    #[must_use]
    pub const fn update_bytes(mut self, bytes: &[u8]) -> Self {
        let mut i = 0;
        while i < bytes.len() {
            self.block[self.block_len] = bytes[i];
            self.block_len += 1;
            self.total_len += 1;
            if self.block_len == 64 {
                self = self.compress();
            }
            i += 1;
        }
        self
    }

    #[must_use]
    pub const fn update_u8(self, v: u8) -> Self {
        self.update_bytes(&[v])
    }

    #[must_use]
    pub const fn update_u16(self, v: u16) -> Self {
        self.update_bytes(&v.to_le_bytes())
    }

    #[must_use]
    pub const fn update_u32(self, v: u32) -> Self {
        self.update_bytes(&v.to_le_bytes())
    }

    #[must_use]
    pub const fn update_str(self, s: &str) -> Self {
        self.update_u32(s.len() as u32).update_bytes(s.as_bytes())
    }

    #[must_use]
    pub const fn update_digest(self, d: &[u8; 32]) -> Self {
        self.update_bytes(d)
    }

    #[must_use]
    pub const fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self = self.update_u8(0x80);
        while self.block_len != 56 {
            self = self.update_u8(0);
        }
        self = self.update_bytes(&bit_len.to_be_bytes());
        let mut out = [0u8; 32];
        let mut i = 0;
        while i < 8 {
            let word = self.state[i].to_be_bytes();
            let o = i * 4;
            out[o] = word[0];
            out[o + 1] = word[1];
            out[o + 2] = word[2];
            out[o + 3] = word[3];
            i += 1;
        }
        out
    }
}

impl Default for ShapeHasher {
    fn default() -> Self {
        Self::new()
    }
}

#[must_use]
pub const fn shape_struct(name: &str, fields: &[&str]) -> [u8; 32] {
    let mut h = ShapeHasher::new()
        .update_str("struct")
        .update_str(name)
        .update_u32(fields.len() as u32);
    let mut i = 0;
    while i < fields.len() {
        h = h.update_str(fields[i]);
        i += 1;
    }
    h.finalize()
}

#[must_use]
pub const fn shape_tags(name: &str, variants: &[(&str, u8)]) -> [u8; 32] {
    let mut h = ShapeHasher::new()
        .update_str("tags")
        .update_str(name)
        .update_u32(variants.len() as u32);
    let mut i = 0;
    while i < variants.len() {
        h = h.update_str(variants[i].0).update_u8(variants[i].1);
        i += 1;
    }
    h.finalize()
}

#[must_use]
pub const fn shape_combine(domain: &str, parts: &[[u8; 32]]) -> [u8; 32] {
    let mut h = ShapeHasher::new()
        .update_str(domain)
        .update_u32(parts.len() as u32);
    let mut i = 0;
    while i < parts.len() {
        h = h.update_digest(&parts[i]);
        i += 1;
    }
    h.finalize()
}

#[macro_export]
macro_rules! wire {
    ($ty:ty { $($field:ident),* $(,)? }) => {
        impl $crate::Wire for $ty {
            fn write(&self, out: &mut Vec<u8>) {
                let Self { $($field),* } = self;
                $($crate::Wire::write($field, out);)*
            }
            fn read(input: &mut $crate::Reader<'_>) -> $crate::Result<Self> {
                Ok(Self { $($field: $crate::Wire::read(input)?),* })
            }
        }
        impl $crate::Shape for $ty {
            const SHAPE: [u8; 32] = $crate::shape_struct(stringify!($ty), &[$(stringify!($field)),*]);
        }
    };
}

#[macro_export]
macro_rules! tags {
    ($vis:vis enum $ty:ident { $($variant:ident = $tag:literal),* $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(u8)]
        $vis enum $ty { $($variant = $tag),* }
        impl $crate::Wire for $ty {
            fn write(&self, out: &mut Vec<u8>) { out.push(*self as u8); }
            fn read(input: &mut $crate::Reader<'_>) -> $crate::Result<Self> {
                match input.take(1)?[0] {
                    $($tag => Ok(Self::$variant),)*
                    _ => Err($crate::WireError::Invalid(stringify!($ty))),
                }
            }
        }
        impl $crate::Shape for $ty {
            const SHAPE: [u8; 32] = $crate::shape_tags(stringify!($ty), &[$( (stringify!($variant), $tag) ),*]);
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_const_matches_standard_vectors() {
        let empty = ShapeHasher::new().finalize();
        assert_eq!(
            empty,
            [
                0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f,
                0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b,
                0x78, 0x52, 0xb8, 0x55,
            ]
        );
        let abc = ShapeHasher::new().update_bytes(b"abc").finalize();
        assert_eq!(
            abc,
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad,
            ]
        );
    }

    #[test]
    fn shape_changes_on_field_or_tag_mutation() {
        let a = shape_struct("Item", &["x", "y"]);
        let b = shape_struct("Item", &["y", "x"]);
        let c = shape_struct("Item", &["x", "y", "z"]);
        assert_ne!(a, b);
        assert_ne!(a, c);
        let t1 = shape_tags("Mode", &[("A", 0), ("B", 1)]);
        let t2 = shape_tags("Mode", &[("A", 0), ("B", 2)]);
        assert_ne!(t1, t2);
    }
}
