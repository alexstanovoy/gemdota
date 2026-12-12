//! Canonical little-endian fields. Each collection spends the same allocation
//! budget before reserving. The schema has no recursive types.
use crate::{Error, Result};

pub struct Reader<'a> {
    rest: &'a [u8],
    budget: usize,
}

impl<'a> Reader<'a> {
    pub fn new(rest: &'a [u8], budget: usize) -> Self {
        Self { rest, budget }
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (bytes, rest) = self
            .rest
            .split_at_checked(n)
            .ok_or(Error::Invalid("truncated field"))?;
        self.rest = rest;
        Ok(bytes)
    }

    pub fn reserve<T>(&mut self, count: usize) -> Result<()> {
        if count > self.rest.len() {
            return Err(Error::Invalid("collection length"));
        }
        let size = count
            .checked_mul(size_of::<T>())
            .ok_or(Error::Limit("allocation"))?;
        self.budget = self
            .budget
            .checked_sub(size)
            .ok_or(Error::Limit("allocation"))?;
        Ok(())
    }

    pub fn remaining_budget(&self) -> usize {
        self.budget
    }
    pub fn end(self) -> Result<()> {
        if !self.rest.is_empty() {
            return Err(Error::Invalid("trailing bytes"));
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
            .map_err(|_| Error::Limit("allocation"))?;
        for _ in 0..n {
            values.push(Self::read(input)?);
        }
        Ok(values)
    }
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
            _ => Err(Error::Invalid("boolean")),
        }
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
        (self.len() as u32).write(out);
        T::write_slice(self, out);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        let n = u32::read(input)? as usize;
        input.reserve::<T>(n)?;
        T::read_vec(input, n)
    }
}

impl Wire for String {
    fn write(&self, out: &mut Vec<u8>) {
        (self.len() as u32).write(out);
        out.extend_from_slice(self.as_bytes());
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        let n = u32::read(input)? as usize;
        if n > 1 << 16 {
            return Err(Error::Limit("string"));
        }
        input.reserve::<u8>(n)?;
        std::str::from_utf8(input.take(n)?)
            .map(str::to_owned)
            .map_err(|_| Error::Invalid("UTF-8"))
    }
}

macro_rules! wire {
    ($ty:ty { $($field:ident),* $(,)? }) => {
        impl $crate::wire::Wire for $ty {
            fn write(&self, out: &mut Vec<u8>) {
                let Self { $($field),* } = self;
                $($field.write(out);)*
            }
            fn read(input: &mut $crate::wire::Reader<'_>) -> $crate::Result<Self> {
                Ok(Self { $($field: $crate::wire::Wire::read(input)?),* })
            }
        }
    };
}
pub(crate) use wire;

macro_rules! tags {
    ($vis:vis enum $ty:ident { $($variant:ident = $tag:literal),* $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(u8)]
        $vis enum $ty { $($variant = $tag),* }
        impl $crate::wire::Wire for $ty {
            fn write(&self, out: &mut Vec<u8>) { out.push(*self as u8); }
            fn read(input: &mut $crate::wire::Reader<'_>) -> $crate::Result<Self> {
                match input.take(1)?[0] {
                    $($tag => Ok(Self::$variant),)*
                    _ => Err($crate::Error::Invalid(stringify!($ty))),
                }
            }
        }
    }
}
pub(crate) use tags;
