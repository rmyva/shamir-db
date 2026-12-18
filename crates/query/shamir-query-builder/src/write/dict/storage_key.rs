//! `K(F)` — the storage-key form of a field ID: the smallest of 1/2/4/8
//! little-endian bytes that holds `F`, carried as a MessagePack BIN in
//! record maps (FK1 §A). One shared writer/reader for guest and host.

use thiserror::Error;

/// Canonical payload widths a `K(F)` key may take.
const KEY_WIDTHS: [usize; 4] = [1, 2, 4, 8];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum StorageKeyError {
    #[error("storage key payload must be 1/2/4/8 bytes, got {0}")]
    BadWidth(usize),
    #[error("storage key id must be nonzero")]
    ZeroId,
}

/// The `K(F)` payload bytes for a field ID (little-endian, shortest width).
/// E.g. 300 → `[0x2c, 0x01]` (the BIN itself adds the `c4/c5…` framing).
pub fn storage_key(id: u64) -> Vec<u8> {
    if id <= u8::MAX as u64 {
        vec![id as u8]
    } else if id <= u16::MAX as u64 {
        (id as u16).to_le_bytes().to_vec()
    } else if id <= u32::MAX as u64 {
        (id as u32).to_le_bytes().to_vec()
    } else {
        id.to_le_bytes().to_vec()
    }
}

/// Decode a canonical `K(F)` payload; noncanonical widths (3, 5…8 except
/// 8) are refused, not sniffed.
pub fn storage_key_id(bytes: &[u8]) -> Result<u64, StorageKeyError> {
    if bytes.len() == 1 && bytes[0] == 0 {
        return Err(StorageKeyError::ZeroId);
    }
    match bytes.len() {
        1 => Ok(u64::from(bytes[0])),
        2 => Ok(u64::from(u16::from_le_bytes(bytes.try_into().unwrap()))),
        4 => Ok(u64::from(u32::from_le_bytes(bytes.try_into().unwrap()))),
        8 => Ok(u64::from_le_bytes(bytes.try_into().unwrap())),
        width => Err(StorageKeyError::BadWidth(width)),
    }
}

/// True for a canonical `K(F)` payload width.
pub fn is_canonical_key_width(len: usize) -> bool {
    KEY_WIDTHS.contains(&len)
}
