//! Compact sorted binary localization table (`GD2LOC\0\x01`) shared by cooker and UI runtime.
use crate::{Result, WireError};
use std::collections::BTreeMap;

pub const MAX_LOCALE_ENTRIES: usize = 1 << 20;
pub const COOKED_LOCALE_PREFIX: &[u8; 7] = b"GD2LOC\0";
pub const COOKED_LOCALE_MAGIC: &[u8; 8] = b"GD2LOC\0\x01";
pub const COOKED_LOCALE_HEADER: usize = 20;

/// Strip Source 2 leading `#|gender|#` prefixes (e.g. `#|m|#`) identically across cooker and UI.
pub fn strip_gender_prefix(value: &mut String) {
    if let Some((gender, _)) = value.strip_prefix("#|").and_then(|s| s.split_once("|#"))
        && gender.bytes().all(|c| c.is_ascii_alphabetic())
    {
        value.drain(..4 + gender.len());
    }
}

/// Read an unsigned LEB128 `u32` varint from `bytes` starting at `*pos`.
pub fn read_varint_u32(bytes: &[u8], pos: &mut usize) -> Result<u32> {
    let mut val = 0u32;
    let mut shift = 0u32;
    for _ in 0..5 {
        let b = *bytes
            .get(*pos)
            .ok_or(WireError::Invalid("cooked locale varint eof"))?;
        *pos += 1;
        val |= u32::from(b & 0x7f)
            .checked_shl(shift)
            .ok_or(WireError::Invalid("cooked locale varint overflow"))?;
        if b & 0x80 == 0 {
            return Ok(val);
        }
        shift += 7;
    }
    Err(WireError::Invalid("cooked locale varint too long"))
}

fn write_varint_u32(mut val: u32, out: &mut Vec<u8>) {
    loop {
        let byte = (val & 0x7f) as u8;
        val >>= 7;
        if val == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

/// Encode a sorted `BTreeMap` of lowercased keys -> strings into `GD2LOC\0\x01`.
pub fn encode_cooked_locale(entries: &BTreeMap<String, String>) -> Result<Vec<u8>> {
    let count = u32::try_from(entries.len())
        .ok()
        .filter(|&n| (n as usize) <= MAX_LOCALE_ENTRIES)
        .ok_or(WireError::Limit("cooked locale entries"))?;
    let keys_len: usize = entries.keys().map(String::len).sum();
    let vals_len: usize = entries.values().map(String::len).sum();
    let (Ok(keys_len_u32), Ok(vals_len_u32)) = (u32::try_from(keys_len), u32::try_from(vals_len))
    else {
        return Err(WireError::Limit("cooked locale payload size"));
    };
    let mut out =
        Vec::with_capacity(COOKED_LOCALE_HEADER + entries.len() * 3 + keys_len + vals_len);
    out.extend_from_slice(COOKED_LOCALE_MAGIC);
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&keys_len_u32.to_le_bytes());
    out.extend_from_slice(&vals_len_u32.to_le_bytes());
    for key in entries.keys() {
        let len = u32::try_from(key.len()).map_err(|_| WireError::Limit("cooked locale key"))?;
        write_varint_u32(len, &mut out);
    }
    for val in entries.values() {
        let len = u32::try_from(val.len()).map_err(|_| WireError::Limit("cooked locale val"))?;
        write_varint_u32(len, &mut out);
    }
    for key in entries.keys() {
        out.extend_from_slice(key.as_bytes());
    }
    for val in entries.values() {
        out.extend_from_slice(val.as_bytes());
    }
    Ok(out)
}
