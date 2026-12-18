//! Decode a raw request body into a [`DbRequest`], after the pre-decode
//! classification performed by [`sniff_root`].
//!
//! Only the numeric grammar is admitted: a body classified (or snuffed) as
//! named is refused outright; there is no named decode and no fallback.

use rmp_serde::decode::Error as RmpDecodeError;

use crate::wire::codec::{wire_decode, StrictIdsError};
use crate::wire::db_message::DbRequest;
use crate::wire::preflight::numeric_caps::{
    validate_numeric_request_alias_caps, AliasWalkError, NumericPreflightError,
};
use crate::wire::preflight::raw_cursor::{walk_raw_body, RawCursorError};
use crate::wire::preflight::root_sniff::{sniff_root, BodyCodec, RootSniffError};

/// A successfully decoded request, together with the codec that decoded it.
#[derive(Debug)]
pub struct DecodedRequest {
    pub request: DbRequest,
    pub codec: BodyCodec,
}

/// Why a request body could not be decoded.
///
/// The named grammar is retired: bodies classified as named are
/// refused outright and never decoded or retried; only the `Sniff` and `Named*`
/// compatibility variants and diagnostics remain.
#[derive(Debug)]
pub enum RequestDecodeError {
    /// The root sniff could not classify the body.
    Sniff(RootSniffError),
    /// Named path raw-depth walker refused the body.
    NamedDepth(RawCursorError),
    /// The named path failed its alias-cap preflight validation.
    NamedPreflight(RmpDecodeError),
    /// The named path failed to decode the body as a [`DbRequest`].
    NamedDecode(RmpDecodeError),
    /// Numeric path failed the bounded raw-depth walk.
    NumericDepth(RawCursorError),
    /// Numeric path failed its schema-aware alias cap preflight.
    NumericCaps(NumericPreflightError),
    /// The numeric path failed its strict decode of the body as a [`DbRequest`].
    NumericDecode(StrictIdsError<RmpDecodeError>),
}

impl RequestDecodeError {
    /// Codec a failure reply is encoded in: always numeric; the sniff and
    /// named compatibility variants also answer numeric under the
    /// numeric-only grammar.
    pub fn reply_codec(&self) -> BodyCodec {
        BodyCodec::Numeric
    }
}

impl core::fmt::Display for RequestDecodeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            // Retired named-path diagnostics, kept for API compatibility.
            RequestDecodeError::NamedDepth(e) => write!(f, "named body depth walk failed: {e}"),
            RequestDecodeError::NamedPreflight(e) | RequestDecodeError::NamedDecode(e) => {
                write!(f, "named body refused by the numeric-only grammar: {e}")
            }
            RequestDecodeError::Sniff(e) => write!(f, "request body could not be classified: {e}"),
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
            RequestDecodeError::Sniff(e) => Some(e),
            RequestDecodeError::NamedDepth(e) => Some(e),
            RequestDecodeError::NamedPreflight(e) | RequestDecodeError::NamedDecode(e) => Some(e),
            RequestDecodeError::NumericDepth(e) => Some(e),
            RequestDecodeError::NumericCaps(e) => Some(e),
            RequestDecodeError::NumericDecode(e) => Some(e),
        }
    }
}

/// Decode a raw request body into a [`DbRequest`].
///
/// Only the numeric grammar is admitted. The body is classified once by
/// [`sniff_root`]; a body classified as named is refused before
/// any parsing, with a fixed generic syntax diagnostic and no named decode,
/// no fallback, no retry and no diagnostic echo of the untrusted bytes; a
/// body the sniff itself cannot classify surfaces
/// [`RequestDecodeError::Sniff`]. The numeric path runs the bounded
/// iterative raw-depth walk exactly once over the whole body before any
/// recursive decoding; the numeric alias-cap walk is a separate,
/// schema-aware pass over the same cursor primitives.
pub fn decode_db_request(body: &[u8]) -> Result<DecodedRequest, RequestDecodeError> {
    /// Fixed diagnostic for a body classified (or snuffed) as named: the
    /// named grammar is retired and is never parsed or echoed.
    fn named_refused_decode() -> RmpDecodeError {
        RmpDecodeError::Syntax("numeric request required".to_owned())
    }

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

    let codec = sniff_root(body).map_err(RequestDecodeError::Sniff)?;
    let request = match codec {
        BodyCodec::Named => return Err(RequestDecodeError::NamedDecode(named_refused_decode())),
        BodyCodec::Numeric => {
            // The shared iterative raw walk runs FIRST — before any recursive
            // schema traversal — so the physical depth bound guards the alias
            // walker itself.
            walk_raw_body(body).map_err(RequestDecodeError::NumericDepth)?;
            match validate_numeric_request_alias_caps(body) {
                Ok(()) => {}
                Err(AliasWalkError::Cap(collection)) => {
                    // The alias cap fires before any typed decode so a
                    // duplicate-key flood can never buffer.
                    return Err(RequestDecodeError::NumericCaps(
                        NumericPreflightError::AliasCapExceeded(collection),
                    ));
                }
                Err(AliasWalkError::Raw(error)) => {
                    // Raw-only refusals the typed strict decoder cannot
                    // reproduce: retired tombstones and raw BIN marker
                    // provenance (rmp-serde routes an invalid-UTF-8 STR to
                    // the same serde bytes callback as a genuine BIN).
                    return Err(RequestDecodeError::NumericCaps(error));
                }
                Err(AliasWalkError::Typed(error)) => {
                    // Schema-shape refusal: the typed strict decode is the
                    // authority for the class; keep the raw class only if it
                    // accepts the bytes.
                    match numeric_decode(body) {
                        Err(error) => return Err(error),
                        Ok(_) => return Err(RequestDecodeError::NumericCaps(error)),
                    }
                }
            }
            numeric_decode(body)?
        }
    };
    Ok(DecodedRequest { request, codec })
}
