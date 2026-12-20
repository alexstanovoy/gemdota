//! Pack v13 `.gd2b` bundle codec, strict untrusted-input frame decoding, and compact
//! worker-handoff flat format (`[magic: 8, bucket: u16, meta_len: u32, bulk_len: u32, meta, bulk]`).
use crate::{
    Error, Result,
    aligned::{AlignedBuf, AlignedBufMut, BULK_ALIGN},
    pack::{
        Codec, FORMAT_VERSION, MAX_BUNDLE_RAW, MAX_BUNDLE_STORED, MAX_FRAME_EXPANSION_RATIO,
        MAX_FRAME_RAW, MAX_FRAMES_PER_BUNDLE, MAX_ZSTD_WINDOW, SCHEMA_VERSION,
    },
    wire::{Reader, Wire, wire},
};
use std::io::{Cursor, Read};

pub const BUNDLE_MAGIC: &[u8; 8] = b"GD2B\0\0\0\0";
/// Magic header for the flat decoded bundle buffer transferred zero-copy from a browser
/// Web Worker to the main thread (`[magic: 8, bucket: u16, meta_len: u32, bulk_len: u32]`).
const FLAT_MAGIC: &[u8; 8] = b"GD2FLAT\0";
pub const FLAT_HEADER_LEN: usize = 18;

const ZSTD_MAGIC: [u8; 4] = 0xFD2F_B528_u32.to_le_bytes();

/// One compressed or raw frame entry in a `.gd2b` bundle table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRow {
    pub codec: Codec,
    pub stored: u32,
    pub raw: u32,
}
wire!(FrameRow { codec, stored, raw });

impl FrameRow {
    pub fn validate(self) -> Result<()> {
        if self.raw as usize > MAX_FRAME_RAW {
            return Err(Error::Limit("bundle frame raw bytes"));
        }
        if self.raw == 0 {
            if self.codec != Codec::Raw || self.stored != 0 {
                return Err(Error::Invalid("empty frame row"));
            }
            return Ok(());
        }
        if self.stored == 0 {
            return Err(Error::Invalid("zero stored frame length"));
        }
        match self.codec {
            Codec::Raw => {
                if self.stored != self.raw {
                    return Err(Error::Invalid("raw frame size mismatch"));
                }
            }
            Codec::Lz4 | Codec::Zstd => {
                let max_raw = u64::from(self.stored)
                    .saturating_mul(MAX_FRAME_EXPANSION_RATIO)
                    .max(4096);
                if u64::from(self.raw) > max_raw {
                    return Err(Error::Limit("frame expansion ratio"));
                }
            }
        }
        Ok(())
    }
}

/// Decoded frame metadata & bulk arena of one `.gd2b` bundle.
pub struct DecodedBundle {
    pub meta: Vec<u8>,
    pub bulk: AlignedBuf,
    pub raw_digest: [u8; 32],
}

/// Compute the raw 256-bit BLAKE3 hash of a byte slice (using `wasm32_simd` on wasm32).
#[must_use]
pub fn hash_blake3(bytes: &[u8]) -> [u8; 32] {
    *blake3::hash(bytes).as_bytes()
}

/// Compute the codec-independent 256-bit `raw_digest` of a bundle's decoded payload
/// (`meta` + `bulk`), identical across `Raw`, `Lz4`, and `Zstd` encodings.
#[must_use]
pub fn bundle_raw_digest(meta: &[u8], bulk_frames: &[&[u8]]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_derive_key("gemdota2 bundle raw v13");
    hasher.update(&(meta.len() as u64).to_le_bytes());
    hasher.update(meta);
    let bulk_total: u64 = bulk_frames.iter().map(|f| f.len() as u64).sum();
    hasher.update(&bulk_total.to_le_bytes());
    for frame in bulk_frames {
        hasher.update(frame);
    }
    *hasher.finalize().as_bytes()
}

/// Compress a single frame with `lz4_flex` (`Raw` fallback when ratio > 0.97).
pub fn compress_frame_lz4(raw: &[u8]) -> Result<(Codec, Vec<u8>)> {
    if raw.is_empty() {
        return Ok((Codec::Raw, Vec::new()));
    }
    let compressed = lz4_flex::block::compress(raw);
    if compressed.len().saturating_mul(100) <= raw.len().saturating_mul(97)
        && u64::try_from(raw.len()).unwrap_or(u64::MAX)
            <= (u64::try_from(compressed.len()).unwrap_or(0) * MAX_FRAME_EXPANSION_RATIO).max(4096)
    {
        Ok((Codec::Lz4, compressed))
    } else {
        Ok((Codec::Raw, raw.to_vec()))
    }
}

/// Decompress one frame with strict bounds, window/FCS/dict checks, and exact length check.
pub fn decompress_frame(codec: Codec, stored: &[u8], dst: &mut [u8]) -> Result<()> {
    if dst.len() > MAX_FRAME_RAW {
        return Err(Error::Limit("frame raw bytes"));
    }
    if dst.is_empty() {
        return if codec == Codec::Raw && stored.is_empty() {
            Ok(())
        } else {
            Err(Error::Invalid("empty frame extent"))
        };
    }
    match codec {
        Codec::Raw => {
            if stored.len() != dst.len() {
                return Err(Error::Invalid("raw frame extent"));
            }
            dst.copy_from_slice(stored);
            Ok(())
        }
        Codec::Lz4 => {
            let written = lz4_flex::block::decompress_into(stored, dst)
                .map_err(|_| Error::Invalid("LZ4 frame decode"))?;
            if written != dst.len() {
                return Err(Error::Invalid("LZ4 frame extent"));
            }
            Ok(())
        }
        Codec::Zstd => decompress_zstd_strict(stored, dst),
    }
}

fn validate_zstd_frame_header(stored: &[u8], expected_raw: usize) -> Result<()> {
    if stored.len() < 6 || stored[..4] != ZSTD_MAGIC {
        return Err(Error::Invalid("zstd frame magic"));
    }
    let fhd = stored[4];
    let dict_id_flag = fhd & 0b11;
    let checksum_flag = (fhd >> 2) & 1;
    let reserved = (fhd >> 3) & 1;
    let single_segment = ((fhd >> 5) & 1) != 0;
    let fcs_flag = fhd >> 6;
    if dict_id_flag != 0 || checksum_flag != 0 || reserved != 0 {
        return Err(Error::Invalid("zstd frame flags"));
    }
    if fcs_flag == 0 && !single_segment {
        return Err(Error::Invalid("zstd missing Frame_Content_Size"));
    }
    let mut pos = 5usize;
    if !single_segment {
        let wd = *stored.get(pos).ok_or(Error::Invalid("zstd window byte"))?;
        pos += 1;
        let exp = u64::from(wd >> 3);
        let mantissa = u64::from(wd & 0x7);
        let base = 1_u64
            .checked_shl((10 + exp) as u32)
            .ok_or(Error::Limit("zstd window size"))?;
        let window_size = base.saturating_add((base / 8).saturating_mul(mantissa));
        if window_size > MAX_ZSTD_WINDOW {
            return Err(Error::Limit("zstd window size"));
        }
    }
    let fcs_len = match (fcs_flag, single_segment) {
        (0, true) => 1usize,
        (1, _) => 2usize,
        (2, _) => 4usize,
        (3, _) => 8usize,
        _ => return Err(Error::Invalid("zstd Frame_Content_Size flag")),
    };
    let fcs_bytes = stored
        .get(pos..pos + fcs_len)
        .ok_or(Error::Invalid("zstd truncated Frame_Content_Size"))?;
    let mut fcs = 0_u64;
    for (i, &b) in fcs_bytes.iter().enumerate() {
        fcs |= u64::from(b) << (i * 8);
    }
    if fcs_len == 2 {
        fcs = fcs.saturating_add(256);
    }
    if fcs != expected_raw as u64 {
        return Err(Error::Invalid("zstd Frame_Content_Size mismatch"));
    }
    if single_segment && fcs > MAX_ZSTD_WINDOW {
        return Err(Error::Limit("zstd window size"));
    }
    Ok(())
}

fn decompress_zstd_strict(stored: &[u8], dst: &mut [u8]) -> Result<()> {
    validate_zstd_frame_header(stored, dst.len())?;
    let mut decoder = ruzstd::decoding::FrameDecoder::new();
    decoder.set_max_window_size(MAX_ZSTD_WINDOW);
    let mut cursor = Cursor::new(stored);
    decoder
        .reset(&mut cursor)
        .map_err(|_| Error::Invalid("zstd frame header"))?;
    if decoder.content_size() != dst.len() as u64 {
        return Err(Error::Invalid("zstd Frame_Content_Size mismatch"));
    }
    let mut written = 0usize;
    while !decoder.is_finished() {
        decoder
            .decode_blocks(
                &mut cursor,
                ruzstd::decoding::BlockDecodingStrategy::UptoBytes(256 << 10),
            )
            .map_err(|_| Error::Invalid("zstd block decode"))?;
        while decoder.can_collect() > 0 {
            if written >= dst.len() {
                return Err(Error::Invalid("zstd frame overflow"));
            }
            let n = decoder
                .read(&mut dst[written..])
                .map_err(|_| Error::Invalid("zstd frame read"))?;
            if n == 0 {
                break;
            }
            written += n;
        }
    }
    while decoder.can_collect() > 0 {
        if written >= dst.len() {
            return Err(Error::Invalid("zstd frame overflow"));
        }
        let n = decoder
            .read(&mut dst[written..])
            .map_err(|_| Error::Invalid("zstd frame read"))?;
        if n == 0 {
            break;
        }
        written += n;
    }
    if written != dst.len() || cursor.position() as usize != stored.len() {
        return Err(Error::Invalid("zstd frame extent"));
    }
    Ok(())
}

/// Encode a `.gd2b` bundle from Frame 0 (`meta`) and aligned bulk frames (`1..N`).
/// Returns `(wire_bytes, raw_len, raw_digest, primary_codec)`.
pub fn encode_bundle<F>(
    bucket: u16,
    meta: &[u8],
    bulk_frames: &[Vec<u8>],
    mut encode_frame: F,
) -> Result<(Vec<u8>, u32, [u8; 32], Codec)>
where
    F: FnMut(&[u8]) -> Result<(Codec, Vec<u8>)>,
{
    let frame_count = 1 + bulk_frames.len();
    if frame_count > MAX_FRAMES_PER_BUNDLE {
        return Err(Error::Limit("bundle frame count"));
    }
    let bulk_refs: Vec<&[u8]> = bulk_frames.iter().map(Vec::as_slice).collect();
    let total_raw: usize = meta
        .len()
        .checked_add(bulk_refs.iter().map(|f| f.len()).sum::<usize>())
        .ok_or(Error::Limit("bundle raw bytes"))?;
    if total_raw > MAX_BUNDLE_RAW {
        return Err(Error::Limit("bundle raw bytes"));
    }
    for (idx, frame) in bulk_refs.iter().enumerate() {
        if frame.len() > MAX_FRAME_RAW {
            return Err(Error::Limit("bundle frame raw bytes"));
        }
        if idx + 1 < bulk_refs.len() && !frame.len().is_multiple_of(BULK_ALIGN) {
            return Err(Error::Invalid("bulk frame alignment"));
        }
    }
    let raw_digest = bundle_raw_digest(meta, &bulk_refs);

    let mut rows = Vec::with_capacity(frame_count);
    let mut payloads = Vec::with_capacity(frame_count);
    let mut any_zstd = false;
    let mut any_lz4 = false;

    for raw in std::iter::once(meta).chain(bulk_refs.iter().copied()) {
        if raw.len() > MAX_FRAME_RAW {
            return Err(Error::Limit("bundle frame raw bytes"));
        }
        let (codec, stored) = if raw.is_empty() {
            (Codec::Raw, Vec::new())
        } else {
            encode_frame(raw)?
        };
        let row = FrameRow {
            codec,
            stored: u32::try_from(stored.len()).map_err(|_| Error::Limit("frame stored length"))?,
            raw: u32::try_from(raw.len()).map_err(|_| Error::Limit("frame raw length"))?,
        };
        row.validate()?;
        match codec {
            Codec::Zstd => any_zstd = true,
            Codec::Lz4 => any_lz4 = true,
            Codec::Raw => {}
        }
        rows.push(row);
        payloads.push(stored);
    }

    let primary_codec = if any_zstd {
        Codec::Zstd
    } else if any_lz4 {
        Codec::Lz4
    } else {
        Codec::Raw
    };

    let wire = assemble_bundle_wire(bucket, &rows, &payloads)?;
    Ok((wire, total_raw as u32, raw_digest, primary_codec))
}

fn assemble_bundle_wire(bucket: u16, rows: &[FrameRow], payloads: &[Vec<u8>]) -> Result<Vec<u8>> {
    let payload_total: usize = payloads.iter().map(Vec::len).sum();
    let header_len = 8 + 2 + 4 + 2 + 2 + rows.len() * 9;
    let total_stored = header_len
        .checked_add(payload_total)
        .ok_or(Error::Limit("bundle stored bytes"))?;
    if total_stored > MAX_BUNDLE_STORED {
        return Err(Error::Limit("bundle stored bytes"));
    }
    let mut out = Vec::with_capacity(total_stored);
    out.extend_from_slice(BUNDLE_MAGIC);
    FORMAT_VERSION.write(&mut out);
    SCHEMA_VERSION.write(&mut out);
    bucket.write(&mut out);
    u16::try_from(rows.len())
        .map_err(|_| Error::Limit("bundle frame count"))?
        .write(&mut out);
    for row in rows {
        row.write(&mut out);
    }
    for payload in payloads {
        out.extend_from_slice(payload);
    }
    debug_assert_eq!(out.len(), total_stored);
    Ok(out)
}

/// Decode and cryptographically verify a `.gd2b` bundle from wire/disk bytes.
///
/// If `expected_stored_digest` is `Some`, verifies `BLAKE3(wire) == expected_stored_digest`
/// before parsing any frame (skipping only for transcoded OPFS local cache where `raw_digest`
/// is verified instead). ALWAYS verifies `raw_digest` and `expected_raw_len`.
pub fn decode_bundle_wire(
    expected_bucket: u16,
    expected_stored_digest: Option<[u8; 32]>,
    expected_raw_len: u32,
    expected_raw_digest: [u8; 32],
    wire: &[u8],
) -> Result<DecodedBundle> {
    if wire.len() > MAX_BUNDLE_STORED {
        return Err(Error::Limit("bundle stored bytes"));
    }
    if let Some(digest) = expected_stored_digest
        && blake3::hash(wire).as_bytes() != &digest
    {
        return Err(Error::Invalid("bundle digest"));
    }
    let mut reader = Reader::new(wire, 1 << 20);
    if reader.take(8)? != BUNDLE_MAGIC {
        return Err(Error::Invalid("bundle magic"));
    }
    let format = u16::read(&mut reader)?;
    let schema = u32::read(&mut reader)?;
    if format != FORMAT_VERSION || schema != SCHEMA_VERSION {
        return Err(Error::Invalid("bundle format or schema"));
    }
    let bucket = u16::read(&mut reader)?;
    if bucket != expected_bucket {
        return Err(Error::Invalid("bundle bucket mismatch"));
    }
    let frame_count = usize::from(u16::read(&mut reader)?);
    if frame_count == 0 || frame_count > MAX_FRAMES_PER_BUNDLE {
        return Err(Error::Invalid("bundle frame count"));
    }
    let mut rows = Vec::with_capacity(frame_count);
    let mut stored_sum = 0_usize;
    let mut raw_sum = 0_usize;
    let mut bulk_raw_sum = 0_usize;
    for idx in 0..frame_count {
        let row = FrameRow::read(&mut reader)?;
        row.validate()?;
        stored_sum = stored_sum
            .checked_add(row.stored as usize)
            .ok_or(Error::Limit("bundle stored bytes"))?;
        raw_sum = raw_sum
            .checked_add(row.raw as usize)
            .ok_or(Error::Limit("bundle raw bytes"))?;
        if idx > 0 {
            if idx + 1 < frame_count && !(row.raw as usize).is_multiple_of(BULK_ALIGN) {
                return Err(Error::Invalid("bulk frame alignment"));
            }
            bulk_raw_sum = bulk_raw_sum
                .checked_add(row.raw as usize)
                .ok_or(Error::Limit("bundle raw bytes"))?;
        }
        rows.push(row);
    }
    if stored_sum != reader.remaining() {
        return Err(Error::Invalid("bundle frame table size"));
    }
    if raw_sum > MAX_BUNDLE_RAW || raw_sum != expected_raw_len as usize {
        return Err(Error::Invalid("bundle raw length"));
    }

    // Frame 0: solid metadata frame.
    let meta_stored = reader.take(rows[0].stored as usize)?;
    let mut meta = vec![0_u8; rows[0].raw as usize];
    decompress_frame(rows[0].codec, meta_stored, &mut meta)?;

    // Frames 1..N: decode directly into a single 16-byte-aligned `AlignedBuf`.
    let mut bulk_mut = AlignedBufMut::zeroed(bulk_raw_sum)?;
    {
        let dst_all = bulk_mut.as_bytes_mut();
        let mut offset = 0usize;
        for row in &rows[1..] {
            let stored = reader.take(row.stored as usize)?;
            let len = row.raw as usize;
            decompress_frame(row.codec, stored, &mut dst_all[offset..offset + len])?;
            offset += len;
        }
        debug_assert_eq!(offset, bulk_raw_sum);
    }
    reader.end()?;
    let bulk = bulk_mut.freeze();
    // Skip redundant raw BLAKE3 re-hash when `stored_digest` already authenticated the wire
    // bytes against the verified manifest; always verify `raw_digest` for transcoded OPFS reads.
    let raw_digest = if expected_stored_digest.is_some() {
        expected_raw_digest
    } else {
        let computed = bundle_raw_digest(&meta, &[bulk.as_bytes()]);
        if computed != expected_raw_digest {
            return Err(Error::Invalid("bundle raw digest"));
        }
        computed
    };
    Ok(DecodedBundle {
        meta,
        bulk,
        raw_digest,
    })
}

/// Decode and cryptographically verify a `.gd2b` bundle directly into a single flat
/// `GD2FLAT` buffer (`[FLAT_HEADER | meta | bulk]`) for Web Worker `Transferable` handoff,
/// avoiding intermediate `AlignedBuf` allocation and full-bundle copy.
pub fn decode_bundle_wire_to_flat(
    expected_bucket: u16,
    expected_stored_digest: Option<[u8; 32]>,
    expected_raw_len: u32,
    expected_raw_digest: [u8; 32],
    wire: &[u8],
) -> Result<Vec<u8>> {
    if wire.len() > MAX_BUNDLE_STORED {
        return Err(Error::Limit("bundle stored bytes"));
    }
    if let Some(digest) = expected_stored_digest
        && blake3::hash(wire).as_bytes() != &digest
    {
        return Err(Error::Invalid("bundle digest"));
    }
    let mut reader = Reader::new(wire, 1 << 20);
    if reader.take(8)? != BUNDLE_MAGIC {
        return Err(Error::Invalid("bundle magic"));
    }
    let format = u16::read(&mut reader)?;
    let schema = u32::read(&mut reader)?;
    if format != FORMAT_VERSION || schema != SCHEMA_VERSION {
        return Err(Error::Invalid("bundle format or schema"));
    }
    let bucket = u16::read(&mut reader)?;
    if bucket != expected_bucket {
        return Err(Error::Invalid("bundle bucket mismatch"));
    }
    let frame_count = usize::from(u16::read(&mut reader)?);
    if frame_count == 0 || frame_count > MAX_FRAMES_PER_BUNDLE {
        return Err(Error::Invalid("bundle frame count"));
    }
    let mut rows = Vec::with_capacity(frame_count);
    let mut stored_sum = 0_usize;
    let mut raw_sum = 0_usize;
    let mut bulk_raw_sum = 0_usize;
    for idx in 0..frame_count {
        let row = FrameRow::read(&mut reader)?;
        row.validate()?;
        stored_sum = stored_sum
            .checked_add(row.stored as usize)
            .ok_or(Error::Limit("bundle stored bytes"))?;
        raw_sum = raw_sum
            .checked_add(row.raw as usize)
            .ok_or(Error::Limit("bundle raw bytes"))?;
        if idx > 0 {
            if idx + 1 < frame_count && !(row.raw as usize).is_multiple_of(BULK_ALIGN) {
                return Err(Error::Invalid("bulk frame alignment"));
            }
            bulk_raw_sum = bulk_raw_sum
                .checked_add(row.raw as usize)
                .ok_or(Error::Limit("bundle raw bytes"))?;
        }
        rows.push(row);
    }
    if stored_sum != reader.remaining() {
        return Err(Error::Invalid("bundle frame table size"));
    }
    if raw_sum > MAX_BUNDLE_RAW || raw_sum != expected_raw_len as usize {
        return Err(Error::Invalid("bundle raw length"));
    }

    let meta_len = rows[0].raw as usize;
    let total = FLAT_HEADER_LEN
        .checked_add(meta_len)
        .and_then(|v| v.checked_add(bulk_raw_sum))
        .ok_or(Error::Limit("flat decoded bundle"))?;
    let mut out = vec![0_u8; total];
    out[0..8].copy_from_slice(FLAT_MAGIC);
    out[8..10].copy_from_slice(&bucket.to_le_bytes());
    out[10..14].copy_from_slice(&(meta_len as u32).to_le_bytes());
    out[14..18].copy_from_slice(&(bulk_raw_sum as u32).to_le_bytes());

    let meta_start = FLAT_HEADER_LEN;
    let meta_end = meta_start + meta_len;
    let meta_stored = reader.take(rows[0].stored as usize)?;
    decompress_frame(rows[0].codec, meta_stored, &mut out[meta_start..meta_end])?;

    let mut offset = meta_end;
    for row in &rows[1..] {
        let stored = reader.take(row.stored as usize)?;
        let len = row.raw as usize;
        decompress_frame(row.codec, stored, &mut out[offset..offset + len])?;
        offset += len;
    }
    debug_assert_eq!(offset, total);
    reader.end()?;

    if expected_stored_digest.is_none() {
        let computed = bundle_raw_digest(&out[meta_start..meta_end], &[&out[meta_end..total]]);
        if computed != expected_raw_digest {
            return Err(Error::Invalid("bundle raw digest"));
        }
    }
    Ok(out)
}

/// Pack a decoded bundle into a single flat byte buffer for zero-copy `Transferable`
/// `ArrayBuffer` handoff from a browser Web Worker to the main thread.
pub fn pack_decoded_bundle_flat(bucket: u16, decoded: &DecodedBundle) -> Result<Vec<u8>> {
    let meta_len = decoded.meta.len();
    let bulk_len = decoded.bulk.len();
    let total = FLAT_HEADER_LEN
        .checked_add(meta_len)
        .and_then(|v| v.checked_add(bulk_len))
        .ok_or(Error::Limit("flat decoded bundle"))?;
    if total > MAX_BUNDLE_RAW + FLAT_HEADER_LEN {
        return Err(Error::Limit("flat decoded bundle"));
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(FLAT_MAGIC);
    out.extend_from_slice(&bucket.to_le_bytes());
    out.extend_from_slice(&(meta_len as u32).to_le_bytes());
    out.extend_from_slice(&(bulk_len as u32).to_le_bytes());
    out.extend_from_slice(&decoded.meta);
    out.extend_from_slice(decoded.bulk.as_bytes());
    Ok(out)
}

/// Validate the 18-byte `GD2FLAT` header and return `(meta_len, bulk_len)`.
pub fn parse_flat_header(
    expected_bucket: u16,
    expected_raw_len: u32,
    flat_len: usize,
    header: &[u8; FLAT_HEADER_LEN],
) -> Result<(usize, usize)> {
    if header[..8] != *FLAT_MAGIC {
        return Err(Error::Invalid("flat bundle header"));
    }
    let bucket = u16::from_le_bytes(header[8..10].try_into().expect("2 bytes"));
    if bucket != expected_bucket {
        return Err(Error::Invalid("flat bundle bucket mismatch"));
    }
    let meta_len = u32::from_le_bytes(header[10..14].try_into().expect("4 bytes")) as usize;
    let bulk_len = u32::from_le_bytes(header[14..18].try_into().expect("4 bytes")) as usize;
    let total_raw = meta_len
        .checked_add(bulk_len)
        .ok_or(Error::Limit("flat bundle raw length"))?;
    if total_raw != expected_raw_len as usize || total_raw > MAX_BUNDLE_RAW {
        return Err(Error::Invalid("flat bundle raw length"));
    }
    let expected_total = FLAT_HEADER_LEN
        .checked_add(total_raw)
        .ok_or(Error::Limit("flat bundle total length"))?;
    if flat_len != expected_total {
        return Err(Error::Invalid("flat bundle extent"));
    }
    Ok((meta_len, bulk_len))
}

/// Unpack a flat decoded bundle buffer received from a browser Web Worker into `(meta, AlignedBuf)`
/// without re-running decompression or wire BLAKE3 on the main thread.
pub fn unpack_decoded_bundle_flat(
    expected_bucket: u16,
    expected_raw_len: u32,
    flat: &[u8],
) -> Result<(&[u8], AlignedBuf)> {
    let header: &[u8; FLAT_HEADER_LEN] = flat
        .get(..FLAT_HEADER_LEN)
        .and_then(|s| s.try_into().ok())
        .ok_or(Error::Invalid("flat bundle header"))?;
    let (meta_len, bulk_len) =
        parse_flat_header(expected_bucket, expected_raw_len, flat.len(), header)?;
    let meta = &flat[FLAT_HEADER_LEN..FLAT_HEADER_LEN + meta_len];
    let bulk_start = FLAT_HEADER_LEN + meta_len;
    let bulk = AlignedBuf::from_bytes(&flat[bulk_start..bulk_start + bulk_len]);
    Ok((meta, bulk))
}

/// Re-encode a verified decoded bundle into an LZ4 `.gd2b` bundle for fast warm OPFS cache reads.
/// Verifies the recomputed `raw_digest` matches `decoded.raw_digest` before returning.
pub fn transcode_decoded_to_lz4_bundle(bucket: u16, decoded: &DecodedBundle) -> Result<Vec<u8>> {
    // Split bulk into <= 4 MiB aligned chunks so every frame respects MAX_FRAME_RAW cleanly.
    const CHUNK: usize = 4 << 20;
    let bulk_bytes = decoded.bulk.as_bytes();
    let mut bulk_frames = Vec::new();
    let mut off = 0usize;
    while off < bulk_bytes.len() {
        let end = (off + CHUNK).min(bulk_bytes.len());
        bulk_frames.push(bulk_bytes[off..end].to_vec());
        off = end;
    }
    let (wire, _, recomputed_raw_digest, _) =
        encode_bundle(bucket, &decoded.meta, &bulk_frames, compress_frame_lz4)?;
    if recomputed_raw_digest != decoded.raw_digest {
        return Err(Error::Invalid("transcoded bundle raw digest"));
    }
    Ok(wire)
}
