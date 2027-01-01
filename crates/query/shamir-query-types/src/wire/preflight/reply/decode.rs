//! The single gated decoder for peer-supplied database replies, under the
//! numeric grammar only.

use std::fmt;

use crate::wire::codec::{wire_decode, StrictIdsError};
use crate::wire::db_message::DbResponse;
use crate::wire::preflight::numeric_root::{check_numeric_root, RootRefusal};
use crate::wire::preflight::raw_cursor::{walk_raw_body, RawCursorError};

/// Why a peer-supplied database response could not be decoded.
#[derive(Debug)]
pub enum ReplyDecodeError {
    /// The complete raw body failed structural validation, or its root is
    /// not a body at all.
    Raw(RawCursorError),
    /// The reply is keyed by text; only numeric replies are accepted.
    NotNumeric,
    /// The reply failed its strict decode.
    NumericDecode(StrictIdsError<rmp_serde::decode::Error>),
}

impl fmt::Display for ReplyDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReplyDecodeError::Raw(error) => write!(f, "strict decode refused: {error}"),
            ReplyDecodeError::NotNumeric => f.write_str(
                "strict decode refused: the reply is keyed by text, not by numeric field ids",
            ),
            ReplyDecodeError::NumericDecode(error) => {
                write!(f, "numeric reply failed strict decode: {error}")
            }
        }
    }
}

impl std::error::Error for ReplyDecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ReplyDecodeError::Raw(error) => Some(error),
            ReplyDecodeError::NotNumeric => None,
            ReplyDecodeError::NumericDecode(error) => Some(error),
        }
    }
}

/// Decode a complete peer-supplied reply body.
///
/// The complete body is walked iteratively with the raw-depth bound before
/// recursive deserialization, also when the root is keyed by text. No refusal
/// echoes the untrusted bytes.
pub fn decode_db_response(body: &[u8]) -> Result<DbResponse, ReplyDecodeError> {
    let text_keyed = match check_numeric_root(body) {
        Ok(()) => false,
        Err(RootRefusal::TextKeys) => true,
        Err(_) => return Err(ReplyDecodeError::Raw(RawCursorError::Malformed)),
    };
    walk_raw_body(body).map_err(ReplyDecodeError::Raw)?;
    if text_keyed {
        return Err(ReplyDecodeError::NotNumeric);
    }
    let response = wire_decode::<DbResponse>(body).map_err(|error| {
        ReplyDecodeError::NumericDecode(match error {
            // Replace parser text from untrusted bytes with a fixed generic
            // diagnostic; typed variants carry no body text.
            StrictIdsError::Decode(_) => StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(
                "numeric reply decode failed".to_owned(),
            )),
            typed => typed,
        })
    })?;
    // WireFault itself retains unknown numeric codes (including when nested
    // in a reply). The top-level future classifier consumes the raw body to
    // recover its readable future-code label.
    if matches!(
        &response,
        DbResponse::Error { fault } if fault.raw_code.is_some()
    ) {
        return Err(ReplyDecodeError::NumericDecode(StrictIdsError::Decode(
            rmp_serde::decode::Error::Syntax("numeric reply decode failed".to_owned()),
        )));
    }
    Ok(response)
}
