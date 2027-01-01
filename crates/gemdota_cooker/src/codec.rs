//! Cooker-only deterministic frame encoders (`Zstd`, `Lz4`, `Raw`) for Pack v13 bundles.
//!
//! C `zstd` is strictly cooker-only (`G43`); the runtime decodes via pure-Rust `ruzstd` and
//! `lz4_flex`. Every emitted Zstd frame enforces `WindowLog <= 23` (`<= 8 MiB`), explicit
//! `Frame_Content_Size`, zero dictionary, zero checksum, and single-threaded determinism.
#[cfg(test)]
use gemdota_assets::pack::decompress_frame;
use gemdota_assets::{
    Codec, Error, Result,
    pack::{MAX_FRAME_EXPANSION_RATIO, compress_frame_lz4},
};
use zstd::zstd_safe::CParameter;

/// Default Zstd compression level balancing high ratio with fast offline cook speed.
pub const DEFAULT_ZSTD_LEVEL: i32 = 9;
/// Maximum Zstd window log matching runtime `MAX_ZSTD_WINDOW = 8 MiB` (`2^23`).
pub const MAX_ZSTD_WINDOW_LOG: u32 = 23;

/// Stable encoder stamp recorded next to `current.json` so incremental bundle reuse strictly
/// refuses whenever the codec, Zstd library version, compression level, or window log changes.
#[must_use]
pub fn encoder_stamp(codec: Codec, zstd_level: i32) -> String {
    match codec {
        Codec::Raw => "raw:v1".to_owned(),
        Codec::Lz4 => "lz4-flex:v1".to_owned(),
        Codec::Zstd => format!(
            "zstd:v{}:level={zstd_level}:wlog={MAX_ZSTD_WINDOW_LOG}",
            zstd::zstd_safe::version_number()
        ),
    }
}

/// Reusable deterministic frame encoder (avoids per-frame zstd `CCtx` allocation across bundles).
pub struct FrameEncoder {
    codec: Codec,
    zstd: Option<zstd::bulk::Compressor<'static>>,
}

impl FrameEncoder {
    pub fn new(codec: Codec) -> Result<Self> {
        Self::with_zstd_level(codec, DEFAULT_ZSTD_LEVEL)
    }

    pub fn with_zstd_level(codec: Codec, level: i32) -> Result<Self> {
        let zstd = if codec == Codec::Zstd {
            let mut compressor = zstd::bulk::Compressor::new(level)
                .map_err(|_| Error::Invalid("zstd compressor init"))?;
            compressor
                .set_parameter(CParameter::WindowLog(MAX_ZSTD_WINDOW_LOG))
                .map_err(|_| Error::Invalid("zstd window log"))?;
            compressor
                .set_parameter(CParameter::ContentSizeFlag(true))
                .map_err(|_| Error::Invalid("zstd content size flag"))?;
            compressor
                .set_parameter(CParameter::ChecksumFlag(false))
                .map_err(|_| Error::Invalid("zstd checksum flag"))?;
            compressor
                .set_parameter(CParameter::NbWorkers(0))
                .map_err(|_| Error::Invalid("zstd workers"))?;
            Some(compressor)
        } else {
            None
        };
        Ok(Self { codec, zstd })
    }

    /// Encode `raw` deterministically with 0.97 raw-fallback ratio and 1024x zip-bomb cap.
    pub fn encode(&mut self, raw: &[u8]) -> Result<(Codec, Vec<u8>)> {
        match self.codec {
            Codec::Raw => Ok((Codec::Raw, raw.to_vec())),
            Codec::Lz4 => compress_frame_lz4(raw),
            Codec::Zstd => {
                if raw.len() < 64 {
                    return Ok((Codec::Raw, raw.to_vec()));
                }
                let compressor = self
                    .zstd
                    .as_mut()
                    .ok_or(Error::Invalid("zstd compressor missing"))?;
                let compressed = compressor
                    .compress(raw)
                    .map_err(|_| Error::Invalid("zstd compress"))?;
                if compressed.len().saturating_mul(100) > raw.len().saturating_mul(97) {
                    return Ok((Codec::Raw, raw.to_vec()));
                }
                // Keep every emitted frame strictly within the runtime's 1024x zip-bomb cap
                // (ultra-sparse RLE textures compress >1024x in Zstd; LZ4 is <= ~256x).
                if (compressed.len() as u64).saturating_mul(MAX_FRAME_EXPANSION_RATIO)
                    < raw.len() as u64
                {
                    return compress_frame_lz4(raw);
                }
                Ok((Codec::Zstd, compressed))
            }
        }
    }
}

/// One-shot deterministic frame encoder respecting Pack v13 codec contracts.
pub fn encode_frame(codec: Codec, raw: &[u8]) -> Result<(Codec, Vec<u8>)> {
    FrameEncoder::new(codec)?.encode(raw)
}

/// Encode `raw` with deterministic single-threaded Zstd (`window <= 8 MiB`, explicit FCS,
/// no dict/checksum). Falls back to `Codec::Raw` when compression saves `< 3%`.
pub fn compress_frame_zstd(raw: &[u8], level: i32) -> Result<(Codec, Vec<u8>)> {
    FrameEncoder::with_zstd_level(Codec::Zstd, level)?.encode(raw)
}

/// Self-check helper verifying an encoded frame round-trips through the runtime decoder.
#[cfg(test)]
pub fn verify_frame_roundtrip(codec: Codec, raw: &[u8]) -> Result<()> {
    let (used, stored) = encode_frame(codec, raw)?;
    let mut decoded = vec![0_u8; raw.len()];
    decompress_frame(used, &stored, &mut decoded)?;
    if decoded != raw {
        return Err(Error::Invalid("frame roundtrip mismatch"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zstd_and_lz4_frames_are_deterministic_and_decode_through_runtime() {
        let sample: Vec<u8> = (0..131_072)
            .map(|i| ((i * 13 + (i >> 6)) % 23) as u8)
            .collect();
        let mut enc = FrameEncoder::new(Codec::Zstd).expect("encoder");
        let (codec_a, bytes_a) = enc.encode(&sample).expect("zstd encode A");
        let (codec_b, bytes_b) = enc.encode(&sample).expect("zstd encode B");
        assert_eq!(codec_a, Codec::Zstd);
        assert_eq!(codec_a, codec_b);
        assert_eq!(
            bytes_a, bytes_b,
            "reused zstd encoder must be bit-deterministic"
        );
        assert!(bytes_a.len() < sample.len() / 4);
        verify_frame_roundtrip(Codec::Zstd, &sample).expect("zstd runtime decode");
        verify_frame_roundtrip(Codec::Lz4, &sample).expect("lz4 runtime decode");

        // Incompressible pseudo-random payload must fall back cleanly to Raw.
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let random: Vec<u8> = (0..4096)
            .map(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                (state >> 56) as u8
            })
            .collect();
        let (codec_r, bytes_r) = enc.encode(&random).expect("raw fallback");
        assert_eq!(codec_r, Codec::Raw);
        assert_eq!(bytes_r, random);

        // Ultra-sparse 2 MiB solid mask exceeds 1024x in Zstd -> falls back to Lz4 (<= 256x).
        let sparse = vec![0_u8; 2 << 20];
        let (codec_s, bytes_s) = enc.encode(&sparse).expect("sparse fallback");
        assert_eq!(codec_s, Codec::Lz4);
        gemdota_assets::FrameRow {
            codec: codec_s,
            stored: bytes_s.len() as u32,
            raw: sparse.len() as u32,
        }
        .validate()
        .expect("sparse frame must satisfy 1024x expansion cap");
        verify_frame_roundtrip(Codec::Zstd, &sparse).expect("sparse roundtrip");
    }
}
