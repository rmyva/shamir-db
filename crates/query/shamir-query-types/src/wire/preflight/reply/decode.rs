//! The single gated decoder for peer-supplied database replies.
//!
//! Only the numeric grammar is admitted: replies classified (or snuffed) as
//! named are refused outright, with no named decode and no fallback.

use std::fmt;

use crate::wire::codec::{wire_decode, StrictIdsError};
use crate::wire::db_message::DbResponse;
use crate::wire::preflight::raw_cursor::{walk_raw_body, RawCursorError};
use crate::wire::preflight::root_sniff::{sniff_root, BodyCodec};

/// Why a peer-supplied database response could not be decoded.
///
/// The named grammar is retired: named replies and sniff failures never fall
/// back to a named decode. The `Named*` variants are retained only for API
/// compatibility. The only one still produced is [`ReplyDecodeError::NamedKindTag`],
/// which is now the generic refusal for replies classified (or snuffed) as named.
#[derive(Debug)]
pub enum ReplyDecodeError {
    /// The complete raw body failed structural validation, or the body could
    /// not be classified as numeric at all.
    Raw(RawCursorError),
    /// Reply classified (or snuffed) as named; refused because only the
    /// numeric grammar is admitted.
    NamedKindTag,
    /// Named response deserialization failed (retired; never produced).
    NamedDecode(rmp_serde::decode::Error),
    /// Numeric response deserialization failed.
    NumericDecode(StrictIdsError<rmp_serde::decode::Error>),
}

impl fmt::Display for ReplyDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReplyDecodeError::Raw(error) => write!(f, "strict decode refused: {error}"),
            ReplyDecodeError::NamedKindTag => {
                f.write_str("strict decode refused: named reply; only numeric replies are accepted")
            }
            ReplyDecodeError::NamedDecode(error) => write!(f, "{error}"),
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
            ReplyDecodeError::NamedKindTag => None,
            ReplyDecodeError::NamedDecode(error) => Some(error),
            ReplyDecodeError::NumericDecode(error) => Some(error),
        }
    }
}

/// Decode a complete peer-supplied reply body under the numeric grammar only.
///
/// The complete body is walked iteratively with the raw-depth bound before
/// recursive deserialization. A body the sniff classifies as named — or fails
/// to classify at all — is refused without being decoded; there is no named
/// decode and no fallback, and no diagnostic echo of the untrusted bytes.
pub fn decode_db_response(body: &[u8]) -> Result<(DbResponse, BodyCodec), ReplyDecodeError> {
    let codec = sniff_root(body).map_err(|_| ReplyDecodeError::Raw(RawCursorError::Malformed))?;
    walk_raw_body(body).map_err(ReplyDecodeError::Raw)?;

    match codec {
        BodyCodec::Named => Err(ReplyDecodeError::NamedKindTag),
        BodyCodec::Numeric => wire_decode::<DbResponse>(body)
            .map(|response| (response, codec))
            .map_err(|error| {
                ReplyDecodeError::NumericDecode(match error {
                    // Replace parser text from untrusted bytes with a fixed
                    // generic diagnostic; typed variants carry no body text.
                    StrictIdsError::Decode(_) => StrictIdsError::Decode(
                        rmp_serde::decode::Error::Syntax("numeric reply decode failed".to_owned()),
                    ),
                    typed => typed,
                })
            }),
    }
}
