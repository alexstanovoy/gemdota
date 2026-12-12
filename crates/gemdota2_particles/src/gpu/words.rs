//! A shader argument is a stream of 32-bit words. Scalars occupy one word,
//! 64-bit integers two, low first. Aggregates start with (tag, inclusive length).
//! A struct or tuple's tag is its field count, an enum's is its variant index,
//! an option's is 0 or 1, a sequence's is its element count. This allows WGSL
//! to skip a variable-size input without interpreting its contents.
//! String values index host metadata. The renderer consumes resolved asset IDs.

use super::Program;
use serde::{
    Serialize,
    ser::{self, Impossible},
};
use std::fmt;

#[derive(Debug)]
pub struct Error(String);
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl std::error::Error for Error {}
impl ser::Error for Error {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self(msg.to_string())
    }
}

type Result<T> = std::result::Result<T, Error>;

impl Program {
    pub(super) fn argument(&mut self, value: &impl Serialize) -> Result<u32> {
        let offset = self.words.len();
        value.serialize(&mut *self)?;
        Ok(offset as u32)
    }

    fn word(&mut self, value: u32) -> Result<()> {
        if self.words.len() >= 32 * 1024 * 1024 {
            return Err(Error("particle arguments exceed 128 MiB".into()));
        }
        self.words.push(value);
        Ok(())
    }

    fn record(&mut self, tag: u32) -> Result<Record<'_>> {
        self.word(tag)?;
        self.word(0)?;
        let index = self.words.len() - 2;
        Ok(Record {
            program: self,
            index,
        })
    }

    fn variant(
        &mut self,
        name: &'static str,
        index: u32,
        variant: &'static str,
    ) -> Result<Record<'_>> {
        self.symbols.insert(format!("{name}_{variant}"), index);
        self.record(index)
    }
}

pub struct Record<'a> {
    program: &'a mut Program,
    index: usize,
}

impl Record<'_> {
    fn finish(self) -> Result<()> {
        let size = self.program.words.len() - self.index;
        self.program.words[self.index + 1] = size as u32;
        Ok(())
    }
    fn one<T: Serialize + ?Sized>(self, value: &T) -> Result<()> {
        value.serialize(&mut *self.program)?;
        self.finish()
    }
}

macro_rules! sequence {
    ($trait:ident,$write:ident $(,$key:ident)?)=>{
        impl ser::$trait for Record<'_>{
            type Ok=();
            type Error=Error;
            fn $write<T:Serialize+?Sized>(&mut self,$($key:&'static str,)?value:&T)->Result<()> {
                value.serialize(&mut *self.program)
            }
            fn end(self)->Result<()> {self.finish()}
        }
    }
}
sequence!(SerializeSeq, serialize_element);
sequence!(SerializeTuple, serialize_element);
sequence!(SerializeTupleStruct, serialize_field);
sequence!(SerializeTupleVariant, serialize_field);
sequence!(SerializeStruct, serialize_field, _key);
sequence!(SerializeStructVariant, serialize_field, _key);

macro_rules! word {
    ($($method:ident:$ty:ty),*)=>{$(
        fn $method(self,value:$ty)->Result<()> {self.word(value as u32)}
    )*}
}

impl<'a> ser::Serializer for &'a mut Program {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Record<'a>;
    type SerializeTuple = Record<'a>;
    type SerializeTupleStruct = Record<'a>;
    type SerializeTupleVariant = Record<'a>;
    type SerializeMap = Impossible<(), Error>;
    type SerializeStruct = Record<'a>;
    type SerializeStructVariant = Record<'a>;

    word!(serialize_bool:bool,serialize_char:char,serialize_u8:u8,serialize_i8:i8,serialize_i16:i16,serialize_u16:u16,serialize_i32:i32,serialize_u32:u32);
    fn serialize_f32(self, v: f32) -> Result<()> {
        self.word(v.to_bits())
    }
    fn serialize_u64(self, v: u64) -> Result<()> {
        self.word(v as u32)?;
        self.word((v >> 32) as u32)
    }
    fn serialize_i64(self, v: i64) -> Result<()> {
        self.serialize_u64(v as u64)
    }
    fn serialize_f64(self, v: f64) -> Result<()> {
        self.serialize_u64(v.to_bits())
    }
    fn serialize_str(self, v: &str) -> Result<()> {
        let id = self.strings.len() as u32;
        self.strings.push(v.to_owned());
        self.word(id)
    }
    fn serialize_bytes(self, _: &[u8]) -> Result<()> {
        Err(Error("opaque bytes in particle stage".into()))
    }
    fn serialize_none(self) -> Result<()> {
        self.record(0)?.finish()
    }
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<()> {
        self.record(1)?.one(value)
    }
    fn serialize_unit(self) -> Result<()> {
        self.record(0)?.finish()
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<()> {
        self.serialize_unit()
    }
    fn serialize_unit_variant(
        self,
        name: &'static str,
        index: u32,
        variant: &'static str,
    ) -> Result<()> {
        self.variant(name, index, variant)?.finish()
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<()> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<()> {
        self.variant(name, index, variant)?.one(value)
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<Record<'a>> {
        self.record(len.ok_or_else(|| Error("unsized particle parameter".into()))? as u32)
    }
    fn serialize_tuple(self, len: usize) -> Result<Record<'a>> {
        self.record(len as u32)
    }
    fn serialize_tuple_struct(self, _: &'static str, len: usize) -> Result<Record<'a>> {
        self.record(len as u32)
    }
    fn serialize_tuple_variant(
        self,
        name: &'static str,
        index: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Record<'a>> {
        self.variant(name, index, variant)
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap> {
        Err(Error("unordered particle parameters".into()))
    }
    fn serialize_struct(self, _: &'static str, len: usize) -> Result<Record<'a>> {
        self.record(len as u32)
    }
    fn serialize_struct_variant(
        self,
        name: &'static str,
        index: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Record<'a>> {
        self.variant(name, index, variant)
    }
    fn is_human_readable(&self) -> bool {
        false
    }
}
