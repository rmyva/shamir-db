//! Decode a raw request body into a [`DbRequest`] under the numeric grammar:
//! root admission, the bounded raw walk, the alias caps, then the strict
//! typed decode. There is no other decoder and no retry.

use std::collections::BTreeMap;
use std::fmt;

use rmp_serde::decode::Error as RmpDecodeError;
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::read::filter::MAX_FILTER_DEPTH;
use crate::wire::codec::{wire_decode, StrictIdsError};
use crate::wire::db_message::DbRequest;
use crate::wire::preflight::numeric_caps::{
    validate_numeric_request_alias_caps, AliasWalkError, FieldAction, NumericPreflightError,
    EXECUTE_FIELDS, IDS,
};
use crate::wire::preflight::numeric_root::{check_numeric_root, RootRefusal};
use crate::wire::preflight::raw_cursor::{
    walk_raw_body, walk_raw_request_body, RawCursorError, MAX_RAW_WIRE_DEPTH, MAX_REQUEST_VALUES,
};
use crate::wire::scalars::wire_fault::nesting_limit_in;

/// Why a request body could not be decoded.
#[derive(Debug)]
pub enum RequestDecodeError {
    /// The root was refused before any parsing.
    Root(RootRefusal),
    /// The body failed the bounded raw-depth walk.
    NumericDepth(RawCursorError),
    /// The body holds more than [`MAX_REQUEST_VALUES`] values.
    TooManyValues,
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
            RequestDecodeError::TooManyValues => {
                write!(f, "request holds more than {MAX_REQUEST_VALUES} values")
            }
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
            RequestDecodeError::TooManyValues => None,
            RequestDecodeError::NumericCaps(e) => Some(e),
            RequestDecodeError::NumericDecode(e) => Some(e),
        }
    }
}

/// The preliminary limits of [`decode_db_request`] for a bare batch body (a
/// function's `db_execute`): the raw depth and value bounds and the alias caps.
pub fn check_batch_request_body(body: &[u8]) -> Result<(), RequestDecodeError> {
    walk_bounded(body)?;
    let Some((batch_field, _)) = EXECUTE_FIELDS
        .iter()
        .find(|(_, action)| matches!(action, FieldAction::Batch))
    else {
        return Err(RequestDecodeError::NumericCaps(
            NumericPreflightError::Malformed,
        ));
    };
    // The alias caps are defined on the request envelope: `{Execute: {batch}}`.
    let mut envelope = Vec::with_capacity(body.len() + 16);
    envelope.push(0x81);
    push_uint(&mut envelope, IDS.db_request_execute);
    envelope.push(0x81);
    push_uint(&mut envelope, *batch_field);
    envelope.extend_from_slice(body);
    match validate_numeric_request_alias_caps(&envelope) {
        // A shape refusal is the typed decode's to report.
        Ok(()) | Err(AliasWalkError::Typed(_)) => Ok(()),
        Err(AliasWalkError::Cap(collection)) => Err(RequestDecodeError::NumericCaps(
            NumericPreflightError::AliasCapExceeded(collection),
        )),
        Err(AliasWalkError::Raw(error)) => Err(RequestDecodeError::NumericCaps(error)),
    }
}

/// The raw pass of a request: depth, shape and value count.
fn walk_bounded(body: &[u8]) -> Result<(), RequestDecodeError> {
    match walk_raw_request_body(body) {
        Ok(true) => Ok(()),
        Ok(false) => Err(RequestDecodeError::TooManyValues),
        Err(error) => Err(RequestDecodeError::NumericDepth(error)),
    }
}

/// A MessagePack unsigned id, as fixint or `uint64`.
fn push_uint(out: &mut Vec<u8>, value: u64) {
    match u8::try_from(value) {
        Ok(small) if small < 0x80 => out.push(small),
        _ => {
            out.push(0xcf);
            out.extend_from_slice(&value.to_be_bytes());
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
    walk_bounded(body)?;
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

/// Request variants whose member 0 is `query_version`.
const VERSIONED_REQUESTS: [u64; 6] = [1, 2, 4, 5, 6, 17];

/// The `query_version` of a request body, whatever else the body holds, so
/// that a version this build does not know is named before the strict decode.
pub fn peek_query_version(body: &[u8]) -> Option<u32> {
    walk_raw_body(body).ok()?;
    let root: BTreeMap<u64, VersionMember> = rmp_serde::from_slice(body).ok()?;
    match (root.len(), root.into_iter().next()?) {
        (1, (id, member)) if VERSIONED_REQUESTS.contains(&id) => member.0,
        _ => None,
    }
}

struct VersionMember(Option<u32>);

impl<'de> Deserialize<'de> for VersionMember {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = VersionMember;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a request member map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<VersionMember, A::Error> {
                let mut version = None;
                while let Some(key) = m.next_key::<u64>()? {
                    if key == 0 {
                        version = Some(m.next_value::<u32>()?);
                    } else {
                        m.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(VersionMember(version))
            }
        }
        d.deserialize_map(V)
    }
}
