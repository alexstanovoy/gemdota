//! Canonical little-endian wire codec with shared remaining-bytes and heap allocation budgets.
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

pub mod locale;
pub mod panorama_tags;
pub mod tsv;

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

pub trait Wire: Shape + Sized {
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
        $(impl Shape for $t {
            const SHAPE: [u8; 32] = shape_primitive(stringify!($t), size_of::<$t>(), align_of::<$t>());
        }
        impl Wire for $t {
            fn write(&self, out: &mut Vec<u8>) { out.extend(self.to_le_bytes()); }
            fn read(input: &mut Reader<'_>) -> Result<Self> {
                Ok(Self::from_le_bytes(input.take(size_of::<Self>())?.try_into().expect("fixed width")))
            }
        })+
    };
}
numbers!(u16, i16, u32, i32, u64, i64, f32);

impl Shape for u8 {
    const SHAPE: [u8; 32] = shape_primitive("u8", 1, 1);
}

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

impl Shape for bool {
    const SHAPE: [u8; 32] = shape_primitive("bool", 1, 1);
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

impl Shape for () {
    const SHAPE: [u8; 32] = shape_primitive("unit", 0, 1);
}

impl<A: Shape, B: Shape> Shape for (A, B) {
    const SHAPE: [u8; 32] = shape_combine("tuple2", &[A::SHAPE, B::SHAPE]);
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

impl<T: Shape, const N: usize> Shape for [T; N] {
    const SHAPE: [u8; 32] = ShapeHasher::new()
        .update_str("array")
        .update_u64(N as u64)
        .update_digest(&T::SHAPE)
        .finalize();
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

impl<T: Shape> Shape for Option<T> {
    const SHAPE: [u8; 32] = shape_combine("Option", &[T::SHAPE]);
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

impl<T: Shape> Shape for Vec<T> {
    const SHAPE: [u8; 32] = shape_combine("Vec", &[T::SHAPE]);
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

impl<T: Shape> Shape for Arc<[T]> {
    const SHAPE: [u8; 32] = shape_combine("ArcSlice", &[T::SHAPE]);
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

/// Sharing is invisible on the wire: an `Arc<T>` has the shape and the bytes of its `T`.
impl<T: Shape> Shape for Arc<T> {
    const SHAPE: [u8; 32] = T::SHAPE;
}

impl<T: Wire> Wire for Arc<T> {
    fn write(&self, out: &mut Vec<u8>) {
        T::write(self, out);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        T::read(input).map(Self::new)
    }
}

impl<K: Shape, V: Shape> Shape for BTreeMap<K, V> {
    const SHAPE: [u8; 32] = shape_combine("BTreeMap", &[K::SHAPE, V::SHAPE]);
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

impl Shape for String {
    const SHAPE: [u8; 32] = shape_primitive("String", 0, 1);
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

impl Shape for Arc<str> {
    const SHAPE: [u8; 32] = shape_primitive("ArcStr", 0, 1);
}

impl Wire for Arc<str> {
    fn write(&self, out: &mut Vec<u8>) {
        write_str(self, out);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        String::read(input).map(Arc::from)
    }
}

/// Compile-time structural wire ABI shape digest (`const` dual-lane 128-bit FNV-1a over
/// type names, field names, recursive field types, enum discriminants, and Pod layouts).
pub trait Shape {
    const SHAPE: [u8; 32];
}

/// Extract `<T as Shape>::SHAPE` for a struct field via a zero-cost `fn(&S) -> &T` projector.
#[must_use]
pub const fn field_shape<S, T: Shape>(_: fn(&S) -> &T) -> [u8; 32] {
    T::SHAPE
}

const FNV1A_128_PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
const FNV1A_128_BASIS_LO: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
const FNV1A_128_BASIS_HI: u128 = 0x9e37_79b9_7f4a_7c15_f39c_c060_5ced_c834;

/// Compact `const fn` dual-lane 128-bit FNV-1a ABI fingerprint hasher (`#![forbid(unsafe_code)]`).
#[derive(Clone, Copy)]
pub struct ShapeHasher {
    lo: u128,
    hi: u128,
}

impl ShapeHasher {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            lo: FNV1A_128_BASIS_LO,
            hi: FNV1A_128_BASIS_HI,
        }
    }

    #[must_use]
    pub const fn update_bytes(mut self, bytes: &[u8]) -> Self {
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i] as u128;
            self.lo = (self.lo ^ b).wrapping_mul(FNV1A_128_PRIME);
            self.hi = (self.hi ^ (b ^ 0xa5)).wrapping_mul(FNV1A_128_PRIME);
            i += 1;
        }
        self
    }

    #[must_use]
    pub const fn update_u8(self, v: u8) -> Self {
        self.update_bytes(&[v])
    }

    #[must_use]
    pub const fn update_u32(self, v: u32) -> Self {
        self.update_bytes(&v.to_le_bytes())
    }

    #[must_use]
    pub const fn update_u64(self, v: u64) -> Self {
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
    pub const fn finalize(self) -> [u8; 32] {
        let lo = self.lo.to_le_bytes();
        let hi = self.hi.to_le_bytes();
        let mut out = [0u8; 32];
        let mut i = 0;
        while i < 16 {
            out[i] = lo[i];
            out[16 + i] = hi[i];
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
pub const fn shape_primitive(name: &str, size: usize, align: usize) -> [u8; 32] {
    ShapeHasher::new()
        .update_str("prim")
        .update_str(name)
        .update_u64(size as u64)
        .update_u64(align as u64)
        .finalize()
}

#[must_use]
pub const fn shape_struct_typed(name: &str, fields: &[(&str, [u8; 32])]) -> [u8; 32] {
    let mut h = ShapeHasher::new()
        .update_str("struct")
        .update_str(name)
        .update_u32(fields.len() as u32);
    let mut i = 0;
    while i < fields.len() {
        h = h.update_str(fields[i].0).update_digest(&fields[i].1);
        i += 1;
    }
    h.finalize()
}

#[must_use]
pub const fn variant_shape<A: Shape, R>(_: fn(A) -> R) -> [u8; 32] {
    A::SHAPE
}

#[must_use]
pub const fn unit_variant_shape<R>(_: fn() -> R) -> [u8; 32] {
    <()>::SHAPE
}

#[must_use]
pub const fn shape_enum(name: &str, variants: &[(&str, u8, [u8; 32])]) -> [u8; 32] {
    let mut h = ShapeHasher::new()
        .update_str("enum")
        .update_str(name)
        .update_u32(variants.len() as u32);
    let mut i = 0;
    while i < variants.len() {
        h = h
            .update_str(variants[i].0)
            .update_u8(variants[i].1)
            .update_digest(&variants[i].2);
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
            const SHAPE: [u8; 32] = $crate::shape_struct_typed(
                stringify!($ty),
                &[$( (stringify!($field), $crate::field_shape(|s: &$ty| &s.$field)) ),*],
            );
        }
    };
}

#[macro_export]
macro_rules! wire_enum {
    ($ty:ty { $($tag:literal => $variant:ident $(($val:ident))?),* $(,)? }) => {
        impl $crate::Shape for $ty {
            const SHAPE: [u8; 32] = $crate::shape_enum(
                stringify!($ty),
                &[$( (stringify!($variant), $tag, $crate::wire_enum!(@shape $ty, $variant $(($val))?)) ),*],
            );
        }
        impl $crate::Wire for $ty {
            fn write(&self, out: &mut Vec<u8>) {
                match self {
                    $( $crate::wire_enum!(@pat $variant $(($val))?) => {
                        out.push($tag);
                        $crate::wire_enum!(@write $($val)?, out);
                    } )*
                }
            }
            fn read(input: &mut $crate::Reader<'_>) -> $crate::Result<Self> {
                match input.take(1)?[0] {
                    $( $tag => Ok($crate::wire_enum!(@read $variant $(($val))?, input)), )*
                    _ => Err($crate::WireError::Invalid(stringify!($ty))),
                }
            }
        }
    };
    (@shape $ty:ty, $variant:ident ($val:ident)) => {
        $crate::variant_shape(<$ty>::$variant)
    };
    (@shape $ty:ty, $variant:ident) => {
        $crate::unit_variant_shape(|| <$ty>::$variant)
    };
    (@pat $variant:ident ($val:ident)) => { Self::$variant($val) };
    (@pat $variant:ident) => { Self::$variant };
    (@write $val:ident, $out:ident) => { $crate::Wire::write($val, $out); };
    (@write , $out:ident) => {};
    (@read $variant:ident ($val:ident), $input:ident) => { Self::$variant($crate::Wire::read($input)?) };
    (@read $variant:ident, $input:ident) => { Self::$variant };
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
    fn shape_reflects_field_types_order_and_enum_tags() {
        struct S1 {
            a: i32,
            b: [i16; 2],
        }
        struct S2 {
            a: u32,
            b: [i16; 2],
        }
        struct S3 {
            a: i32,
            b: [u16; 2],
        }
        struct S4 {
            b: [i16; 2],
            a: i32,
        }
        wire!(S1 { a, b });
        wire!(S2 { a, b });
        wire!(S3 { a, b });
        wire!(S4 { b, a });

        let s1_type_flip = shape_struct_typed("S1", &[("a", u32::SHAPE), ("b", <[i16; 2]>::SHAPE)]);
        let s1_arr_flip = shape_struct_typed("S1", &[("a", i32::SHAPE), ("b", <[u16; 2]>::SHAPE)]);
        let s1_reordered = shape_struct_typed("S1", &[("b", <[i16; 2]>::SHAPE), ("a", i32::SHAPE)]);
        assert_ne!(S1::SHAPE, s1_type_flip, "i32 -> u32 must flip SHAPE");
        assert_ne!(S1::SHAPE, s1_arr_flip, "[i16;2] -> [u16;2] must flip SHAPE");
        assert_ne!(S1::SHAPE, s1_reordered, "field reorder must flip SHAPE");
        assert_ne!(S1::SHAPE, S2::SHAPE);
        assert_ne!(S1::SHAPE, S3::SHAPE);
        assert_ne!(S1::SHAPE, S4::SHAPE);

        let e1 = shape_enum("V", &[("Int", 0, i64::SHAPE), ("Float", 1, f32::SHAPE)]);
        let e2 = shape_enum(
            "V",
            &[
                ("Int", 0, i64::SHAPE),
                ("Bool", 1, bool::SHAPE),
                ("Float", 2, f32::SHAPE),
            ],
        );
        assert_ne!(e1, e2, "inserting enum variant must flip SHAPE");
        let t1 = shape_tags("Mode", &[("A", 0), ("B", 1)]);
        let t2 = shape_tags("Mode", &[("A", 0), ("B", 2)]);
        assert_ne!(t1, t2);
    }
}
