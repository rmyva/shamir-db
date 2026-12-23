//! Versioned envelope for engine metadata.
//!
//! Wire form: `[magic="SDP1": 4][version: u16 LE][written_at_nanos: u64 LE]
//! [payload: Postcard]`, the payload produced and consumed by the shared
//! strict Postcard helper in `shamir_types::codecs::basic::postcard`.
//!
//! The 14-byte header keeps the exact width and byte order of the previous
//! generation, so the magic is the envelope's ONLY dispatch point:
//!
//! * `"SDP1"` — this generation, Postcard payload;
//! * `"SDB2"` — the removed bincode generation, refused with
//!   [`MetaError::OldFormat`] (the alpha has no in-place upgrade path; export
//!   with the previous release and import here);
//! * anything else — [`MetaError::BadMagic`].
//!
//! There is no "try Postcard, then bincode" fallback anywhere: a decoder that
//! guessed would happily mis-decode one format as the other.
//!
//! `version` stays the PAYLOAD schema version (`_m.idx` carries 2 once an FTS
//! or functional descriptor is persisted), not a codec version — the codec is
//! identified by the magic alone.

use serde::{Deserialize, Serialize};
use shamir_types::codecs::basic::postcard::{
    from_bytes as decode_postcard, to_bytes as encode_postcard, PostcardError,
};
use std::time::{SystemTime, UNIX_EPOCH};

/// Outer magic of the current (Postcard) envelope generation.
pub const ENVELOPE_MAGIC: [u8; 4] = *b"SDP1";

/// Outer magic of the removed bincode generation. Records still carrying it
/// are a typed old-format refusal, never a decode attempt.
pub const LEGACY_BINCODE_MAGIC: [u8; 4] = *b"SDB2";

/// Default PAYLOAD schema version written by [`MetaEnvelope::new`].
pub const ENVELOPE_VERSION: u16 = 1;

/// Fixed header width: magic (4) + version (`u16` LE, 2) + `written_at_nanos`
/// (`u64` LE, 8). The payload starts exactly here, which is what callers that
/// probe the leading fields of a larger payload and callers that sniff the
/// payload version at a fixed offset rely on.
pub const ENVELOPE_HEADER_LEN: usize = 4 + 2 + 8;

/// Input ceiling for one envelope, enforced before any payload decoding.
///
/// A durable envelope reaches a reader through a WAL frame, which is already
/// capped at 64 MiB (`shamir-wal`'s `MAX_FRAME_BYTES`), so this refuses only
/// input the store itself could not have accepted. A family whose stored
/// envelope may legitimately grow past it must raise this one constant.
pub const MAX_ENVELOPE_BYTES: usize = 64 * 1024 * 1024;

/// Envelope header plus payload.
///
/// [`MetaEnvelope::encode`] is the only writer of the wire form above: the
/// derived `Serialize`/`Deserialize` impls (kept for in-memory transfer and
/// legacy fixtures) neither produce nor consume that framing, because
/// Postcard would encode the header fields as varints.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaEnvelope<T> {
    pub magic: [u8; 4],
    pub version: u16,
    pub written_at_nanos: u64,
    pub payload: T,
}

#[derive(Debug, thiserror::Error)]
pub enum MetaError {
    #[error("bad magic: expected {expected:?}, got {got:?}")]
    BadMagic { expected: [u8; 4], got: [u8; 4] },
    #[error(
        "refusing the {magic:?} bincode-era envelope: unsupported old format, export the data \
         with the previous release and import it into this one"
    )]
    OldFormat { magic: [u8; 4] },
    #[error("unsupported envelope version: {0}")]
    UnsupportedVersion(u16),
    #[error("envelope input of {len} bytes exceeds the {max_bytes}-byte envelope cap")]
    TooLarge { len: usize, max_bytes: usize },
    #[error("decode error: {0}")]
    Decode(String),
    #[error("encode error: {0}")]
    Encode(String),
}

impl<T> MetaEnvelope<T>
where
    T: Serialize + for<'de> Deserialize<'de>,
{
    pub fn new(payload: T) -> Self {
        Self::new_with_version(ENVELOPE_VERSION, payload)
    }

    /// Like [`MetaEnvelope::new`] but with an explicit payload schema version
    /// (identity v2 writes `_m.idx` with version 2; design P34-12 section
    /// (b), item 3).
    pub fn new_with_version(version: u16, payload: T) -> Self {
        Self {
            magic: ENVELOPE_MAGIC,
            version,
            written_at_nanos: now_nanos(),
            payload,
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>, MetaError> {
        let payload = encode_postcard(&self.payload).map_err(encode_error)?;
        let mut bytes = Vec::with_capacity(ENVELOPE_HEADER_LEN + payload.len());
        bytes.extend_from_slice(&self.magic);
        bytes.extend_from_slice(&self.version.to_le_bytes());
        bytes.extend_from_slice(&self.written_at_nanos.to_le_bytes());
        bytes.extend_from_slice(&payload);
        Ok(bytes)
    }

    /// Header-first open that ACCEPTS an explicit set of payload schema
    /// versions and returns the version with the payload (identity v2 reads
    /// `_m.idx` written with version 1 or 2). Strict [`MetaEnvelope::open`]
    /// accepts only version 1.
    ///
    /// This is the PROBE door: the payload is read as a non-strict Postcard
    /// prefix, so `T` may decode only the leading fields of a larger stored
    /// payload (the `shamir-vector` snapshot version probe reads a
    /// `format_version` out of a full manifest this way). Bytes after the
    /// value `T` consumed are tolerated by design here; use
    /// [`MetaEnvelope::open_accepting_exact`] for a payload that is the whole
    /// record.
    pub fn open_accepting(bytes: &[u8], versions: &[u16]) -> Result<(u16, T), MetaError> {
        Self::open_versions(bytes, versions, false)
    }

    /// [`MetaEnvelope::open_accepting`] for a payload that is the WHOLE
    /// record: any byte after the payload is a typed decode refusal.
    pub fn open_accepting_exact(bytes: &[u8], versions: &[u16]) -> Result<(u16, T), MetaError> {
        Self::open_versions(bytes, versions, true)
    }

    /// Version-1 open with the probe semantics of
    /// [`MetaEnvelope::open_accepting`].
    pub fn open(bytes: &[u8]) -> Result<T, MetaError> {
        Self::open_versions(bytes, &[ENVELOPE_VERSION], false).map(|(_, payload)| payload)
    }

    /// [`MetaEnvelope::open`] for a payload that is the WHOLE record: any
    /// byte after the payload is a typed decode refusal.
    pub fn open_exact(bytes: &[u8]) -> Result<T, MetaError> {
        Self::open_versions(bytes, &[ENVELOPE_VERSION], true).map(|(_, payload)| payload)
    }

    fn open_versions(bytes: &[u8], versions: &[u16], exact: bool) -> Result<(u16, T), MetaError> {
        // The input ceiling is checked before the header is even dispatched
        // on: nothing about an over-cap blob is worth looking at.
        if bytes.len() > MAX_ENVELOPE_BYTES {
            return Err(MetaError::TooLarge {
                len: bytes.len(),
                max_bytes: MAX_ENVELOPE_BYTES,
            });
        }
        let (version, payload) = read_header(bytes, versions)?;
        let value = if exact {
            decode_postcard(payload, MAX_ENVELOPE_BYTES).map_err(decode_error)?
        } else {
            take_payload_prefix(payload)?
        };
        Ok((version, value))
    }
}

fn now_nanos() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

/// Dispatch on the magic, refuse an unlisted payload schema version, and hand
/// back the payload region. Runs before any payload decoding so a future (or
/// removed) generation reports the format error, not a misleading payload
/// `Decode` under today's schema.
fn read_header<'a>(bytes: &'a [u8], versions: &[u16]) -> Result<(u16, &'a [u8]), MetaError> {
    if bytes.len() >= 4 {
        let mut magic = [0u8; 4];
        magic.copy_from_slice(&bytes[..4]);
        if magic == LEGACY_BINCODE_MAGIC {
            return Err(MetaError::OldFormat { magic });
        }
        if magic != ENVELOPE_MAGIC {
            return Err(MetaError::BadMagic {
                expected: ENVELOPE_MAGIC,
                got: magic,
            });
        }
    }
    if bytes.len() < ENVELOPE_HEADER_LEN {
        return Err(MetaError::Decode(format!(
            "envelope truncated: {} byte(s) in input, the fixed header needs {ENVELOPE_HEADER_LEN}",
            bytes.len()
        )));
    }
    let mut version_bytes = [0u8; 2];
    version_bytes.copy_from_slice(&bytes[4..6]);
    let version = u16::from_le_bytes(version_bytes);
    if !versions.contains(&version) {
        return Err(MetaError::UnsupportedVersion(version));
    }
    Ok((version, &bytes[ENVELOPE_HEADER_LEN..]))
}

/// Non-strict payload read for the probe door: decode `T` from the front of
/// the payload region and ignore the remainder (`postcard::from_bytes` is
/// documented to leave an unused suffix alone). Truncation is still a typed
/// refusal — only an unused SUFFIX is tolerated, never a short value.
fn take_payload_prefix<T>(payload: &[u8]) -> Result<T, MetaError>
where
    T: for<'de> Deserialize<'de>,
{
    postcard::from_bytes::<T>(payload).map_err(|error| MetaError::Decode(error.to_string()))
}

fn encode_error(error: PostcardError) -> MetaError {
    MetaError::Encode(error.to_string())
}

fn decode_error(error: PostcardError) -> MetaError {
    MetaError::Decode(error.to_string())
}
