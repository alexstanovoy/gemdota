//! Web static CAS store budgets and plain HTTP 200 verification helpers.
//! Pack v13 retires HTTP 206 Range fetches (`pack.bin` / `pack.manifest`) completely in favor
//! of content-addressed immutable static bundles (`roots/<b3>.gd2m`, `blobs/<b3>.gd2b`).
use crate::{
    Error, Pack, Request, Result,
    pack::{MAX_BUCKETS, MAX_MANIFEST, MAX_TOTAL_RAW},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub transfer_bytes: u64,
    pub decoded_bytes: u64,
    pub requests: usize,
}

impl Budget {
    /// Keep boot CPU and network admission strictly bounded.
    pub const FIRST_FRAME: Self = Self {
        transfer_bytes: 36 << 20,
        decoded_bytes: 100 << 20,
        requests: 16,
    };
    pub const MATCH: Self = Self {
        transfer_bytes: MAX_TOTAL_RAW + (MAX_MANIFEST as u64),
        decoded_bytes: MAX_TOTAL_RAW,
        requests: MAX_BUCKETS + 1,
    };
}

/// Check that a manifest stays within the host's web delivery budget.
pub fn check_pack_budget(pack: &Pack, budget: Budget) -> Result<()> {
    if pack.raw_bytes() > budget.decoded_bytes {
        return Err(Error::Limit("web decoded payload"));
    }
    if pack.stored_bytes() > budget.transfer_bytes {
        return Err(Error::Limit("web transfer"));
    }
    if pack.bucket_count() + 1 > budget.requests {
        return Err(Error::Limit("web requests"));
    }
    Ok(())
}

/// Relative URL for a content-addressed manifest inside `store/`.
#[must_use]
pub fn manifest_rel_url(root_b3: [u8; 32]) -> String {
    format!("roots/{}.gd2m", blake3::Hash::from(root_b3).to_hex())
}

/// Relative URL for a content-addressed bundle inside `store/`.
#[must_use]
pub fn bundle_rel_url(bundle_b3: [u8; 32]) -> String {
    format!("blobs/{}.gd2b", blake3::Hash::from(bundle_b3).to_hex())
}

/// Verify plain HTTP 200 status and exact `Content-Length` BEFORE buffering a bundle body.
pub fn check_bundle_http_headers(
    request: Request,
    status: u16,
    content_length: usize,
) -> Result<()> {
    if status != 200 || content_length != request.byte_len() {
        return Err(Error::Invalid("HTTP bundle response"));
    }
    Ok(())
}
