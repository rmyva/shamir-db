//! Validated inner-layout dispatch for the persisted snapshot metadata.
//!
//! Every record is `[magic "SV<kind><generation>"][postcard payload]` (see
//! [`super::codec`]). The payload's leading field is the inner snapshot-layout
//! version, so the probe reads only the frame header plus that field and
//! refuses an unsupported layout BEFORE the full payload is decoded — a
//! record written by a future layout reports `VersionMismatch`, not a
//! misleading payload decode error.
//!
//! The v1 and v2 bincode layouts are removed (alpha has no in-place upgrade
//! path): a record written by the previous release is refused with
//! `SnapshotError::UnsupportedOldFormat` by the frame check, before any
//! payload byte is interpreted. Graph loading additionally requires the
//! supported `hnsw_rs` version; 0.3.4 is rejected with `VersionMismatch` and
//! the backend rebuilds from source.

use super::codec::{
    decode, decode_prefix, RecordKind, MANIFEST_RECORD_MAX_BYTES, SIDECAR_RECORD_MAX_BYTES,
    SNAPSHOT_SUPPORTED_VERSIONS,
};
use super::{SnapshotError, SnapshotManifest, SnapshotSidecar};
use serde::Deserialize;

/// The leading fields of every snapshot payload: the inner layout version.
#[derive(Deserialize)]
struct VersionProbe {
    format_version: u16,
}

fn version(bytes: &[u8], kind: RecordKind) -> Result<u16, SnapshotError> {
    let probe: VersionProbe = decode_prefix(kind, bytes)?;
    if !SNAPSHOT_SUPPORTED_VERSIONS.contains(&probe.format_version) {
        return Err(SnapshotError::VersionMismatch(format!(
            "snapshot format version {} not in supported set {:?}",
            probe.format_version, SNAPSHOT_SUPPORTED_VERSIONS
        )));
    }
    Ok(probe.format_version)
}

pub(super) fn decode_manifest(bytes: &[u8]) -> Result<SnapshotManifest, SnapshotError> {
    version(bytes, RecordKind::MANIFEST)?;
    decode(RecordKind::MANIFEST, bytes, MANIFEST_RECORD_MAX_BYTES)
}

pub(super) fn decode_sidecar(bytes: &[u8]) -> Result<SnapshotSidecar, SnapshotError> {
    version(bytes, RecordKind::SIDECAR)?;
    decode(RecordKind::SIDECAR, bytes, SIDECAR_RECORD_MAX_BYTES)
}

#[cfg(test)]
#[path = "tests/legacy_tests.rs"]
mod tests;
