//! 16-byte-aligned zero-copy bulk arena (`AlignedBuf`), typed spans (`BulkBytes`, `BulkSlice`),
//! and unified bundle codec (`BundleWire` + `bundle_wire!`).
//!
//! All bundle bulk frames decompress directly into a single `Arc<[Chunk16]>` via
//! `bytemuck::cast_slice_mut` (`#![forbid(unsafe_code)]`), allowing GPU textures,
//! world chunks, model vertex/index buffers, and opaque source blobs to borrow
//! contiguous 16-byte-aligned slices with zero intermediate `Vec` allocations.
use crate::{
    Error, Result,
    pack::{MAX_BUNDLE_RAW, MAX_FRAME_RAW},
    wire::{Reader, Shape, ShapeHasher, Wire, wire},
};
use std::{fmt, marker::PhantomData, ops::Deref, sync::Arc};

/// Required byte alignment of every bulk span inside an [`AlignedBuf`].
pub const BULK_ALIGN: usize = 16;

/// Solid-frame target ceiling when grouping small bulk blobs (`< LARGE_BLOB_THRESHOLD`)
/// so small assets share dictionary state while staying cleanly below `MAX_FRAME_RAW`.
pub const SOLID_BULK_FRAME_TARGET: usize = 4 << 20;

/// Blobs at or above this raw byte length occupy their own dedicated bundle frame
/// (`1..N`) so high-entropy payloads can drop to `Codec::Raw` independently.
pub const LARGE_BLOB_THRESHOLD: usize = 256 << 10;

/// Guaranteed 16-byte-aligned backing chunk on every target architecture (including `wasm32`).
#[repr(C, align(16))]
#[derive(Clone, Copy, bytemuck::Zeroable, bytemuck::Pod)]
struct Chunk16([u8; 16]);

const _: () = {
    assert!(align_of::<Chunk16>() == BULK_ALIGN);
    assert!(size_of::<Chunk16>() == BULK_ALIGN);
    assert!(
        cfg!(target_endian = "little"),
        "Pack v13 zero-copy Pod slices require little-endian hosts"
    );
};

/// Byte range inside a bundle's 16-byte-aligned [`AlignedBuf`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ByteSpan {
    pub offset: u32,
    pub len: u32,
}
wire!(ByteSpan { offset, len });

#[derive(Clone)]
enum AlignedBacking {
    /// 16-byte-aligned backing used when decompressing directly into bulk frames.
    Chunks(Arc<Vec<Chunk16>>),
    /// 8-byte-aligned backing adopted zero-copy from an owned `Vec<u8>` (e.g. WASM
    /// `Uint8Array::to_vec()`), eliminating a redundant full-buffer zero-fill pass.
    Bytes(Arc<Vec<u8>>),
}

/// Immutable aligned shared byte buffer (`#![forbid(unsafe_code)]`).
#[derive(Clone)]
pub struct AlignedBuf {
    backing: AlignedBacking,
    len: usize,
}

/// Unique mutable builder backing an [`AlignedBuf`] during bundle decompression or JS copy.
pub struct AlignedBufMut {
    chunks: Arc<Vec<Chunk16>>,
    len: usize,
}

impl AlignedBufMut {
    /// Allocate a zeroed 16-byte-aligned buffer of `len` bytes (`<= MAX_BUNDLE_RAW`)
    /// directly via `alloc_zeroed` with zero secondary copy into `Arc`.
    pub fn zeroed(len: usize) -> Result<Self> {
        if len > MAX_BUNDLE_RAW {
            return Err(Error::Limit("aligned bulk buffer"));
        }
        let chunk_count = len.div_ceil(BULK_ALIGN);
        let chunks = Arc::new(vec![Chunk16([0; 16]); chunk_count]);
        Ok(Self { chunks, len })
    }

    #[must_use]
    pub fn as_bytes_mut(&mut self) -> &mut [u8] {
        let chunks = Arc::get_mut(&mut self.chunks).expect("unique AlignedBufMut");
        &mut bytemuck::cast_slice_mut::<Chunk16, u8>(chunks)[..self.len]
    }

    /// Freeze into an immutable shared [`AlignedBuf`] with zero copies.
    #[must_use]
    pub fn freeze(self) -> AlignedBuf {
        AlignedBuf {
            backing: AlignedBacking::Chunks(self.chunks),
            len: self.len,
        }
    }
}

impl AlignedBuf {
    #[must_use]
    pub fn empty() -> Self {
        Self {
            backing: AlignedBacking::Chunks(Arc::new(Vec::new())),
            len: 0,
        }
    }

    /// Adopt an owned `Vec<u8>` zero-copy when its allocation is at least 8-byte aligned
    /// (covering every `BulkSlice<T>` `Pod` element alignment `<= 8`), falling back to an
    /// aligned copy otherwise.
    pub fn from_vec_aligned(bytes: Vec<u8>) -> Result<Self> {
        if bytes.len() > MAX_BUNDLE_RAW {
            return Err(Error::Limit("aligned bulk buffer"));
        }
        if bytes.is_empty() {
            return Ok(Self::empty());
        }
        if (bytes.as_ptr() as usize).is_multiple_of(8) {
            let len = bytes.len();
            Ok(Self {
                backing: AlignedBacking::Bytes(Arc::new(bytes)),
                len,
            })
        } else {
            Ok(Self::from_bytes(&bytes))
        }
    }

    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Self {
        if bytes.is_empty() {
            return Self::empty();
        }
        let chunk_count = bytes.len().div_ceil(BULK_ALIGN);
        let mut chunks = vec![Chunk16([0; 16]); chunk_count];
        bytemuck::cast_slice_mut::<Chunk16, u8>(&mut chunks)[..bytes.len()].copy_from_slice(bytes);
        Self {
            backing: AlignedBacking::Chunks(Arc::new(chunks)),
            len: bytes.len(),
        }
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        match &self.backing {
            AlignedBacking::Chunks(chunks) => {
                &bytemuck::cast_slice::<Chunk16, u8>(chunks)[..self.len]
            }
            AlignedBacking::Bytes(bytes) => &bytes[..self.len],
        }
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Borrow a validated byte range, enforcing 16-byte offset alignment for non-empty spans.
    pub fn slice(&self, span: ByteSpan) -> Result<&[u8]> {
        if span.len == 0 {
            return Ok(&[]);
        }
        let start = span.offset as usize;
        let len = span.len as usize;
        if !start.is_multiple_of(BULK_ALIGN) {
            return Err(Error::Invalid("bulk span alignment"));
        }
        let end = start
            .checked_add(len)
            .ok_or(Error::Invalid("bulk span overflow"))?;
        self.as_bytes()
            .get(start..end)
            .ok_or(Error::Invalid("bulk span bounds"))
    }

    /// Zero-copy cast of a validated 16-byte-aligned byte span into `&[T]`.
    pub fn cast_slice<T: bytemuck::Pod>(&self, span: ByteSpan) -> Result<&[T]> {
        let bytes = self.slice(span)?;
        if bytes.is_empty() {
            return Ok(&[]);
        }
        bytemuck::try_cast_slice(bytes).map_err(|_| Error::Invalid("bulk slice cast"))
    }
}

impl Default for AlignedBuf {
    fn default() -> Self {
        Self::empty()
    }
}

/// Bundle-aware codec splitting inline metadata (`meta`) from 16-byte-aligned bulk payloads (`bulk`).
pub(crate) trait BundleWire: Shape + Sized {
    fn write_bundle(&self, meta: &mut Vec<u8>, bulk: &mut BulkBuilder) -> Result<()>;
    fn read_bundle(meta: &mut Reader<'_>, bulk: &AlignedBuf) -> Result<Self>;
}

impl<T: BundleWire> BundleWire for Vec<T> {
    fn write_bundle(&self, meta: &mut Vec<u8>, bulk: &mut BulkBuilder) -> Result<()> {
        u32::try_from(self.len())
            .map_err(|_| Error::Limit("bundle vec length"))?
            .write(meta);
        for item in self {
            item.write_bundle(meta, bulk)?;
        }
        Ok(())
    }

    fn read_bundle(meta: &mut Reader<'_>, bulk: &AlignedBuf) -> Result<Self> {
        let n = u32::read(meta)? as usize;
        meta.reserve::<T>(n)?;
        let mut out = Vec::new();
        out.try_reserve_exact(n)
            .map_err(|_| Error::Limit("allocation"))?;
        for _ in 0..n {
            out.push(T::read_bundle(meta, bulk)?);
        }
        Ok(out)
    }
}

impl<T: BundleWire> BundleWire for Option<T> {
    fn write_bundle(&self, meta: &mut Vec<u8>, bulk: &mut BulkBuilder) -> Result<()> {
        self.is_some().write(meta);
        if let Some(value) = self {
            value.write_bundle(meta, bulk)?;
        }
        Ok(())
    }

    fn read_bundle(meta: &mut Reader<'_>, bulk: &AlignedBuf) -> Result<Self> {
        if bool::read(meta)? {
            Ok(Some(T::read_bundle(meta, bulk)?))
        } else {
            Ok(None)
        }
    }
}

/// Generate a single source of truth for both the bundle codec (`BundleWire`) AND structural
/// `Shape` over the exact ordered field list, marking bulk-carrying fields with `@bulk`.
macro_rules! bundle_wire {
    ($ty:ty { $($(@$mode:ident)? $field:ident),* $(,)? }) => {
        impl $crate::aligned::BundleWire for $ty {
            fn write_bundle(
                &self,
                meta: &mut Vec<u8>,
                bulk: &mut $crate::aligned::BulkBuilder,
            ) -> $crate::Result<()> {
                let Self { $($field),* } = self;
                $(bundle_wire!(@write $($mode)? $field, meta, bulk);)*
                Ok(())
            }

            fn read_bundle(
                meta: &mut $crate::wire::Reader<'_>,
                bulk: &$crate::aligned::AlignedBuf,
            ) -> $crate::Result<Self> {
                Ok(Self {
                    $($field: bundle_wire!(@read $($mode)? meta, bulk)?),*
                })
            }
        }

        impl $crate::wire::Shape for $ty {
            const SHAPE: [u8; 32] = $crate::wire::shape_struct_typed(
                stringify!($ty),
                &[$( (stringify!($field), bundle_wire!(@shape $($mode)? $ty, $field)) ),*],
            );
        }
    };
    (@write bulk $field:ident, $meta:ident, $bulk:ident) => {
        $crate::aligned::BundleWire::write_bundle($field, $meta, $bulk)?;
    };
    (@write $field:ident, $meta:ident, $bulk:ident) => {
        $crate::wire::Wire::write($field, $meta);
    };
    (@read bulk $meta:ident, $bulk:ident) => {
        $crate::aligned::BundleWire::read_bundle($meta, $bulk)
    };
    (@read $meta:ident, $bulk:ident) => {
        $crate::wire::Wire::read($meta).map_err($crate::Error::from)
    };
    (@shape bulk $ty:ty, $field:ident) => {
        $crate::wire::shape_combine(
            "bundle_bulk_field",
            &[$crate::wire::field_shape(|s: &$ty| &s.$field)],
        )
    };
    (@shape $ty:ty, $field:ident) => {
        $crate::wire::field_shape(|s: &$ty| &s.$field)
    };
}
pub(crate) use bundle_wire;

/// Generate a single source of truth for both bulk-carrying enum `BundleWire` codecs AND
/// constructor-inferred structural `Shape` (P2-5: eliminates duplicated enum shape tables).
macro_rules! bundle_wire_enum {
    ($ty:ty { $($tag:literal => $variant:ident($val:ident)),* $(,)? }) => {
        impl $crate::wire::Shape for $ty {
            const SHAPE: [u8; 32] = $crate::wire::shape_enum(
                stringify!($ty),
                &[$( (stringify!($variant), $tag, $crate::wire::variant_shape(<$ty>::$variant)) ),*],
            );
        }
        impl $crate::aligned::BundleWire for $ty {
            fn write_bundle(
                &self,
                meta: &mut Vec<u8>,
                bulk: &mut $crate::aligned::BulkBuilder,
            ) -> $crate::Result<()> {
                match self {
                    $( Self::$variant($val) => {
                        $crate::wire::Wire::write(&($tag as u8), meta);
                        $crate::aligned::BundleWire::write_bundle($val, meta, bulk)
                    } )*
                }
            }
            fn read_bundle(
                meta: &mut $crate::wire::Reader<'_>,
                bulk: &$crate::aligned::AlignedBuf,
            ) -> $crate::Result<Self> {
                match <u8 as $crate::wire::Wire>::read(meta)? {
                    $( $tag => Ok(Self::$variant($crate::aligned::BundleWire::read_bundle(meta, bulk)?)), )*
                    _ => Err($crate::Error::Invalid(stringify!($ty))),
                }
            }
        }
    };
}
pub(crate) use bundle_wire_enum;

/// Zero-copy 16-byte-aligned byte span owned by a decoded bundle's [`AlignedBuf`].
#[derive(Clone)]
pub struct BulkBytes {
    buf: AlignedBuf,
    span: ByteSpan,
}

impl BulkBytes {
    #[must_use]
    pub fn empty() -> Self {
        Self {
            buf: AlignedBuf::empty(),
            span: ByteSpan { offset: 0, len: 0 },
        }
    }

    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let len = u32::try_from(bytes.len()).expect("bulk bytes length fits u32");
        Self {
            buf: AlignedBuf::from_bytes(bytes),
            span: ByteSpan { offset: 0, len },
        }
    }

    pub fn from_aligned(buf: AlignedBuf, span: ByteSpan) -> Result<Self> {
        let _ = buf.slice(span)?;
        Ok(Self { buf, span })
    }

    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        if self.span.len == 0 {
            return &[];
        }
        let start = self.span.offset as usize;
        let end = start + self.span.len as usize;
        &self.buf.as_bytes()[start..end]
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.span.len as usize
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.span.len == 0
    }

    /// Drop the reference to the backing [`AlignedBuf`] and return the previous span byte length.
    pub fn clear(&mut self) -> usize {
        let len = self.span.len as usize;
        self.buf = AlignedBuf::empty();
        self.span = ByteSpan { offset: 0, len: 0 };
        len
    }

    /// Rebind this span into a compact newly allocated [`AlignedBuf`] so an earlier giant
    /// bundle arena can be freed immediately after GPU upload.
    pub(crate) fn rebind_aligned(&mut self, buf: AlignedBuf, span: ByteSpan) {
        self.buf = buf;
        self.span = span;
    }
}

/// Compact a set of retained [`BulkBytes`] into one fresh tightly sized 16-byte-aligned
/// [`AlignedBuf`], dropping every reference to the original bundle arena and returning
/// the new arena byte length.
pub(crate) fn repack_bulk_bytes(items: &mut [&mut BulkBytes]) -> usize {
    let mut total = 0usize;
    for item in items.iter() {
        if !item.is_empty() {
            total = total
                .next_multiple_of(BULK_ALIGN)
                .saturating_add(item.len());
        }
    }
    if total == 0 {
        for item in items.iter_mut() {
            let _ = item.clear();
        }
        return 0;
    }
    let Ok(mut out) = AlignedBufMut::zeroed(total) else {
        return total;
    };
    let mut spans = Vec::with_capacity(items.len());
    {
        let dst = out.as_bytes_mut();
        let mut cursor = 0usize;
        for item in items.iter() {
            if item.is_empty() {
                spans.push(ByteSpan { offset: 0, len: 0 });
                continue;
            }
            cursor = cursor.next_multiple_of(BULK_ALIGN);
            let len = item.len();
            dst[cursor..cursor + len].copy_from_slice(item.as_slice());
            spans.push(ByteSpan {
                offset: cursor as u32,
                len: len as u32,
            });
            cursor += len;
        }
    }
    let frozen = out.freeze();
    for (item, span) in items.iter_mut().zip(spans) {
        if span.len == 0 {
            let _ = item.clear();
        } else {
            item.rebind_aligned(frozen.clone(), span);
        }
    }
    total
}

impl Shape for BulkBytes {
    const SHAPE: [u8; 32] = ShapeHasher::new()
        .update_str("BulkBytes")
        .update_digest(&ByteSpan::SHAPE)
        .finalize();
}

impl BundleWire for BulkBytes {
    fn write_bundle(&self, meta: &mut Vec<u8>, bulk: &mut BulkBuilder) -> Result<()> {
        let span = bulk.push_bytes(self.as_slice())?;
        span.write(meta);
        Ok(())
    }

    fn read_bundle(meta: &mut Reader<'_>, bulk: &AlignedBuf) -> Result<Self> {
        let span = ByteSpan::read(meta)?;
        Self::from_aligned(bulk.clone(), span)
    }
}

impl Default for BulkBytes {
    fn default() -> Self {
        Self::empty()
    }
}

impl Deref for BulkBytes {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl AsRef<[u8]> for BulkBytes {
    fn as_ref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl From<Vec<u8>> for BulkBytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self::from_bytes(&bytes)
    }
}

impl From<&[u8]> for BulkBytes {
    fn from(bytes: &[u8]) -> Self {
        Self::from_bytes(bytes)
    }
}

impl<const N: usize> From<[u8; N]> for BulkBytes {
    fn from(bytes: [u8; N]) -> Self {
        Self::from_bytes(&bytes)
    }
}

impl PartialEq for BulkBytes {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}
impl Eq for BulkBytes {}

impl PartialEq<[u8]> for BulkBytes {
    fn eq(&self, other: &[u8]) -> bool {
        self.as_slice() == other
    }
}

impl PartialEq<&[u8]> for BulkBytes {
    fn eq(&self, other: &&[u8]) -> bool {
        self.as_slice() == *other
    }
}

impl<const N: usize> PartialEq<[u8; N]> for BulkBytes {
    fn eq(&self, other: &[u8; N]) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl PartialEq<Vec<u8>> for BulkBytes {
    fn eq(&self, other: &Vec<u8>) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl fmt::Debug for BulkBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_slice().fmt(f)
    }
}

/// Zero-copy 16-byte-aligned typed `Pod` slice backed by a decoded bundle's [`AlignedBuf`].
#[derive(Clone)]
pub struct BulkSlice<T: bytemuck::Pod> {
    buf: AlignedBuf,
    span: ByteSpan,
    _marker: PhantomData<[T]>,
}

impl<T: bytemuck::Pod> BulkSlice<T> {
    #[must_use]
    pub fn empty() -> Self {
        Self {
            buf: AlignedBuf::empty(),
            span: ByteSpan { offset: 0, len: 0 },
            _marker: PhantomData,
        }
    }

    #[must_use]
    pub fn from_slice(values: &[T]) -> Self {
        let bytes = bytemuck::cast_slice(values);
        let len = u32::try_from(bytes.len()).expect("bulk slice byte length fits u32");
        Self {
            buf: AlignedBuf::from_bytes(bytes),
            span: ByteSpan { offset: 0, len },
            _marker: PhantomData,
        }
    }

    pub fn from_aligned(buf: AlignedBuf, span: ByteSpan) -> Result<Self> {
        let _ = buf.cast_slice::<T>(span)?;
        Ok(Self {
            buf,
            span,
            _marker: PhantomData,
        })
    }

    #[must_use]
    pub fn as_slice(&self) -> &[T] {
        if self.span.len == 0 {
            return &[];
        }
        let start = self.span.offset as usize;
        let end = start + self.span.len as usize;
        bytemuck::cast_slice(&self.buf.as_bytes()[start..end])
    }

    #[must_use]
    pub const fn byte_len(&self) -> usize {
        self.span.len as usize
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        match (self.span.len as usize).checked_div(size_of::<T>()) {
            Some(n) => n,
            None => 0,
        }
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.span.len == 0
    }

    /// Drop the reference to the backing [`AlignedBuf`] and return the previous span byte length.
    pub fn clear(&mut self) -> usize {
        let len = self.span.len as usize;
        self.buf = AlignedBuf::empty();
        self.span = ByteSpan { offset: 0, len: 0 };
        len
    }
}

impl<T: bytemuck::Pod + Shape> Shape for BulkSlice<T> {
    const SHAPE: [u8; 32] = ShapeHasher::new()
        .update_str("BulkSlice")
        .update_u64(size_of::<T>() as u64)
        .update_u64(align_of::<T>() as u64)
        .update_digest(&ByteSpan::SHAPE)
        .update_digest(&T::SHAPE)
        .finalize();
}

impl<T: bytemuck::Pod + Shape> BundleWire for BulkSlice<T> {
    fn write_bundle(&self, meta: &mut Vec<u8>, bulk: &mut BulkBuilder) -> Result<()> {
        let span = bulk.push_bytes(bytemuck::cast_slice(self.as_slice()))?;
        span.write(meta);
        Ok(())
    }

    fn read_bundle(meta: &mut Reader<'_>, bulk: &AlignedBuf) -> Result<Self> {
        let span = ByteSpan::read(meta)?;
        Self::from_aligned(bulk.clone(), span)
    }
}

impl<T: bytemuck::Pod> Default for BulkSlice<T> {
    fn default() -> Self {
        Self::empty()
    }
}

impl<T: bytemuck::Pod> Deref for BulkSlice<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl<T: bytemuck::Pod> AsRef<[T]> for BulkSlice<T> {
    fn as_ref(&self) -> &[T] {
        self.as_slice()
    }
}

impl<T: bytemuck::Pod> From<Vec<T>> for BulkSlice<T> {
    fn from(values: Vec<T>) -> Self {
        Self::from_slice(&values)
    }
}

impl<T: bytemuck::Pod> From<&[T]> for BulkSlice<T> {
    fn from(values: &[T]) -> Self {
        Self::from_slice(values)
    }
}

impl<T: bytemuck::Pod + PartialEq> PartialEq for BulkSlice<T> {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}
impl<T: bytemuck::Pod + Eq> Eq for BulkSlice<T> {}

impl<T: bytemuck::Pod + fmt::Debug> fmt::Debug for BulkSlice<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_slice().fmt(f)
    }
}

/// Accumulates 16-byte-aligned bulk slices for one `.gd2b` bundle and partitions them into
/// frames `1..N` (`<= MAX_FRAME_RAW` each, every frame start 16-byte aligned in the decoded arena).
#[derive(Default)]
pub struct BulkBuilder {
    frames: Vec<Vec<u8>>,
    total_offset: usize,
    current_small_open: bool,
}

impl BulkBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_bytes(&mut self, bytes: &[u8]) -> Result<ByteSpan> {
        if bytes.is_empty() {
            return Ok(ByteSpan { offset: 0, len: 0 });
        }
        let padded = bytes.len().next_multiple_of(BULK_ALIGN);
        if padded > MAX_FRAME_RAW {
            return Err(Error::Limit("bundle frame raw bytes"));
        }
        if self.total_offset.saturating_add(padded) > MAX_BUNDLE_RAW {
            return Err(Error::Limit("bundle raw bytes"));
        }
        let len = u32::try_from(bytes.len()).map_err(|_| Error::Limit("bulk span length"))?;
        if bytes.len() >= LARGE_BLOB_THRESHOLD {
            self.current_small_open = false;
            let offset =
                u32::try_from(self.total_offset).map_err(|_| Error::Limit("bulk span offset"))?;
            let mut frame = Vec::with_capacity(padded);
            frame.extend_from_slice(bytes);
            frame.resize(padded, 0);
            self.frames.push(frame);
            self.total_offset += padded;
            Ok(ByteSpan { offset, len })
        } else {
            let need_new = !self.current_small_open
                || self
                    .frames
                    .last()
                    .is_none_or(|f| f.len().saturating_add(padded) > SOLID_BULK_FRAME_TARGET);
            if need_new {
                self.frames.push(Vec::new());
                self.current_small_open = true;
            }
            let offset =
                u32::try_from(self.total_offset).map_err(|_| Error::Limit("bulk span offset"))?;
            let frame = self.frames.last_mut().expect("open small bulk frame");
            frame.extend_from_slice(bytes);
            frame.resize(frame.len() + (padded - bytes.len()), 0);
            self.total_offset += padded;
            Ok(ByteSpan { offset, len })
        }
    }

    #[must_use]
    pub fn into_frames(self) -> Vec<Vec<u8>> {
        self.frames
    }
}
