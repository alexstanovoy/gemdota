//! Canonical little-endian fields shared via `gemdota_wire`.
pub use gemdota_wire::{
    Reader, Result, Shape, ShapeHasher, Wire, WireError, field_shape, shape_combine, shape_enum,
    shape_struct_typed, tags, variant_shape, wire, wire_enum,
};
