//! Versioned Postcard payload carried inside a metadata [`MetaEnvelope`].
//!
//! Every durable family in this crate (repository identity, lifecycle
//! certificate, recovery markers, replication receipt, replication bookmark,
//! seed install receipt) stores its payload as
//! `[envelope magic/version/timestamp][blob]` where the blob is
//! `[generation: u8][Postcard bytes of T]`.
//!
//! Why the extra layer: the record's codec must be decidable from the bytes
//! alone, never by "try Postcard, then bincode" (design
//! `bincode-to-postcard.md` §3). The envelope supplies the outer
//! magic/version gate and this blob supplies the family's own generation, so a
//! record written before the Postcard migration (an unversioned typed payload)
//! cannot be re-interpreted as `[generation][Postcard]` and is REFUSED with a
//! typed error instead of being silently mis-decoded.
//!
//! Budgets are enforced BEFORE any decoding: [`decode`] refuses a whole-record
//! length above `max_bytes` plus the envelope's own framing, and the strict
//! Postcard helper then applies the same cap to the payload it decodes.

use serde::{de::DeserializeOwned, Serialize};
use shamir_storage::error::DbError;
use shamir_types::codecs::basic::postcard::{from_bytes, to_bytes, PostcardError};

use crate::meta::MetaEnvelope;

/// Generation of the Postcard-era payload. Generation 1 and the unversioned
/// typed payloads that preceded it are the pre-migration records; only this
/// generation is readable.
pub(crate) const GENERATION: u8 = 2;

/// Typed refusals of this codec. Callers prefix `what` and choose the
/// `DbError` variant, so every family keeps the error shape its own tests and
/// callers already depend on.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum RecordBlobError {
    /// The envelope magic/version/record framing did not decode.
    #[error("envelope: {0}")]
    Envelope(String),
    /// The envelope decoded but carried no generation byte.
    #[error("record payload is empty")]
    EmptyPayload,
    /// The record was written by a different (older or unknown) generation.
    #[error(
        "unsupported record generation {0}: this release reads only postcard-era \
         records — export from the previous release and import"
    )]
    UnsupportedGeneration(u8),
    /// The whole record exceeds the family's byte budget; nothing was decoded.
    #[error("record of {len} bytes exceeds the {max_bytes}-byte budget")]
    TooLarge { len: usize, max_bytes: usize },
    /// The payload did not decode as the family's type.
    #[error("payload: {0}")]
    Payload(PostcardError),
}

/// Encode `value` as the versioned payload only (no envelope). The production
/// writer and the deterministic-timestamp test producers both build on this,
/// so neither can drift from the other.
pub(crate) fn encode_payload<T>(value: &T) -> Result<Vec<u8>, RecordBlobError>
where
    T: Serialize,
{
    let payload = to_bytes(value).map_err(RecordBlobError::Payload)?;
    let mut blob = Vec::with_capacity(1 + payload.len());
    blob.push(GENERATION);
    blob.extend_from_slice(&payload);
    Ok(blob)
}

/// Encode `value` under the current generation and wrap it in the envelope.
pub(crate) fn encode<T>(value: &T) -> Result<Vec<u8>, RecordBlobError>
where
    T: Serialize,
{
    MetaEnvelope::new(encode_payload(value)?)
        .encode()
        .map_err(|error| RecordBlobError::Envelope(error.to_string()))
}

/// Decode a whole stored record into `T`, enforcing `max_bytes` on the WHOLE
/// record before any decoding. The same cap is then applied to the payload, so
/// a caller's budget covers the envelope framing too and a stale, padded or
/// hostile record is refused without reaching a decoder.
pub(crate) fn decode<T>(bytes: &[u8], max_bytes: usize) -> Result<T, RecordBlobError>
where
    T: DeserializeOwned,
{
    if bytes.len() > max_bytes {
        return Err(RecordBlobError::TooLarge {
            len: bytes.len(),
            max_bytes,
        });
    }
    let blob: Vec<u8> = MetaEnvelope::open_exact(bytes)
        .map_err(|error| RecordBlobError::Envelope(error.to_string()))?;
    let Some((&generation, payload)) = blob.split_first() else {
        return Err(RecordBlobError::EmptyPayload);
    };
    if generation != GENERATION {
        return Err(RecordBlobError::UnsupportedGeneration(generation));
    }
    from_bytes(payload, max_bytes).map_err(RecordBlobError::Payload)
}

/// The generation byte of an envelope-framed blob, if the record framing and
/// generation gate both decode. Used only to CLASSIFY a refused record (legacy
/// versus malformed); it never produces a value.
pub(crate) fn generation_of(bytes: &[u8]) -> Option<u8> {
    let blob: Vec<u8> = MetaEnvelope::open_exact(bytes).ok()?;
    blob.first().copied()
}

/// Format a refused record the way a family's own `DbError` variant expects.
pub(crate) fn storage_error(what: &str, error: RecordBlobError) -> DbError {
    DbError::Storage(format!("{what}: {error}"))
}
