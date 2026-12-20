//! Canonical little-endian fields shared via `gemdota2_wire`.
pub use gemdota2_wire::{
    Reader, Result, Shape, ShapeHasher, Wire, WireError, field_shape, shape_combine, shape_enum,
    shape_struct_typed, tags, variant_shape, wire, wire_enum,
};
