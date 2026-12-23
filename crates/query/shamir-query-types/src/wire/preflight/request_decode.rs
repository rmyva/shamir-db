//! Decode a raw request body into a [`DbRequest`] under the numeric grammar:
//! root admission, the bounded raw walk, the alias caps, then the strict
//! typed decode. There is no other decoder and no retry.

use rmp_serde::decode::Error as RmpDecodeError;

use crate::read::filter::MAX_FILTER_DEPTH;
use crate::wire::codec::{wire_decode, StrictIdsError};
use crate::wire::db_message::DbRequest;
use crate::wire::preflight::numeric_caps::{
    validate_numeric_request_alias_caps, AliasWalkError, NumericPreflightError,
};
use crate::wire::preflight::numeric_root::{check_numeric_root, RootRefusal};
use crate::wire::preflight::raw_cursor::{walk_raw_body, RawCursorError, MAX_RAW_WIRE_DEPTH};
use crate::wire::scalars::wire_fault::nesting_limit_in;

/// Why a request body could not be decoded.
#[derive(Debug)]
pub enum RequestDecodeError {
    /// The root was refused before any parsing.
    Root(RootRefusal),
    /// The body failed the bounded raw-depth walk.
    NumericDepth(RawCursorError),
    /// The body failed its schema-aware alias cap preflight.
    NumericCaps(NumericPreflightError),
    /// The body failed its strict decode as a [`DbRequest`].
    NumericDecode(StrictIdsError<RmpDecodeError>),
}

impl RequestDecodeError {
    /// The nesting bound that refused the body, if that is why it was refused.
    pub fn nesting_limit(&self) -> Option<u64> {
        match self {
            RequestDecodeError::NumericDepth(RawCursorError::DepthExceeded) => {
                Some(MAX_RAW_WIRE_DEPTH as u64)
            }
            // The raw walk already bounds the physical depth, so the alias
            // walk can only hit the filter bound.
            RequestDecodeError::NumericCaps(NumericPreflightError::DepthExceeded) => {
                Some(MAX_FILTER_DEPTH as u64)
            }
            RequestDecodeError::NumericDecode(error) => nesting_limit_in(&error.to_string()),
            _ => None,
        }
    }
}

impl core::fmt::Display for RequestDecodeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            // Clients see this text on the wire.
            RequestDecodeError::Root(RootRefusal::TextKeys) => f.write_str(
                "named body refused by the numeric-only grammar: numeric request required",
            ),
            RequestDecodeError::Root(e) => write!(f, "request body could not be classified: {e}"),
            RequestDecodeError::NumericDepth(e) => write!(f, "numeric body depth walk failed: {e}"),
            RequestDecodeError::NumericCaps(e) => {
                write!(f, "numeric body failed cap validation: {e}")
            }
            RequestDecodeError::NumericDecode(e) => {
                write!(f, "numeric request decode refused: {e}")
            }
        }
    }
}

impl std::error::Error for RequestDecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            RequestDecodeError::Root(e) => Some(e),
            RequestDecodeError::NumericDepth(e) => Some(e),
            RequestDecodeError::NumericCaps(e) => Some(e),
            RequestDecodeError::NumericDecode(e) => Some(e),
        }
    }
}

/// Decode a raw request body into a [`DbRequest`].
///
/// A root that is not numeric is refused before any parsing, without echoing
/// the untrusted bytes. The bounded iterative raw-depth walk runs exactly once
/// over the whole body before any recursive decoding; the alias-cap walk is a
/// separate, schema-aware pass over the same cursor primitives.
pub fn decode_db_request(body: &[u8]) -> Result<DbRequest, RequestDecodeError> {
    /// Strict numeric typed decode with the fixed generic diagnostic for
    /// parser text from untrusted bytes; typed variants carry no body text.
    fn numeric_decode(body: &[u8]) -> Result<DbRequest, RequestDecodeError> {
        // Task #2334: the typed refusal (including the strict decoder's
        // structured `Member` context and serde's member-index diagnostics)
        // is kept verbatim — member ids, member names and nesting paths are
        // static grammar facts; untrusted body text is never echoed because
        // every refusal site now emits a static message.
        wire_decode::<DbRequest>(body).map_err(RequestDecodeError::NumericDecode)
    }

    check_numeric_root(body).map_err(RequestDecodeError::Root)?;
    // The shared iterative raw walk runs FIRST — before any recursive schema
    // traversal — so the physical depth bound guards the alias walker itself.
    walk_raw_body(body).map_err(RequestDecodeError::NumericDepth)?;
    match validate_numeric_request_alias_caps(body) {
        Ok(()) => {}
        Err(AliasWalkError::Cap(collection)) => {
            // The alias cap fires before any typed decode so a duplicate-key
            // flood can never buffer.
            return Err(RequestDecodeError::NumericCaps(
                NumericPreflightError::AliasCapExceeded(collection),
            ));
        }
        Err(AliasWalkError::Raw(error)) => {
            // Raw-only refusals the typed strict decoder cannot reproduce:
            // retired tombstones and raw BIN marker provenance (rmp-serde
            // routes an invalid-UTF-8 STR to the same serde bytes callback as
            // a genuine BIN).
            return Err(RequestDecodeError::NumericCaps(error));
        }
        Err(AliasWalkError::Typed(error)) => {
            // Schema-shape refusal: the typed strict decode is the authority
            // for the class; keep the raw class only if it accepts the bytes.
            numeric_decode(body)?;
            return Err(RequestDecodeError::NumericCaps(error));
        }
    }
    numeric_decode(body)
}
