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
    };
}
