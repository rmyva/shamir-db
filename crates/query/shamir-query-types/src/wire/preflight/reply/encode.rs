//! The single outbound reply encoder and the body-codec selector.

use serde::Serialize;

use crate::wire::codec::wire_encode;
use crate::wire::preflight::root_sniff::BodyCodec;

/// A DB reply body could not be encoded under the requested [`BodyCodec`].
#[derive(Debug)]
pub struct ReplyEncodeError {
    /// The codec that was requested and failed.
    pub codec: BodyCodec,
    /// The underlying MessagePack serialization error.
    pub source: rmp_serde::encode::Error,
}

impl core::fmt::Display for ReplyEncodeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Must be EXACTLY the inner error text: clients see it via
        // `format!("encode_error: {}", e)` in the handler.
        f.write_str(&self.source.to_string())
    }
}

impl std::error::Error for ReplyEncodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Encode one outbound DB reply body under the explicitly requested codec.
///
/// Only [`BodyCodec::Numeric`] is encodable: it produces the shared numeric
/// [`wire_encode`] bytes. There is NO fallback from one codec to the other.
/// [`BodyCodec::Named`] is rejected without serializing the body: it yields a
/// fixed serialization error that does not echo any reply content.
pub fn encode_reply<T: Serialize + ?Sized>(
    reply: &T,
    codec: BodyCodec,
) -> Result<Vec<u8>, ReplyEncodeError> {
    let encoded = match codec {
        BodyCodec::Named => Err(rmp_serde::encode::Error::InvalidDataModel(
            "named body codec is not supported",
        )),
        BodyCodec::Numeric => wire_encode(reply),
    };
    encoded.map_err(|source| ReplyEncodeError { codec, source })
}

/// HTTP header carrying the caller's requested body codec.
pub const BODY_CODEC_HEADER: &str = "x-shamir-body-codec";

/// Why the body-codec header could not be interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyCodecHeaderError {
    /// A single value that is neither `named` nor `numeric`.
    Invalid,
    /// Two or more header values were present.
    Duplicate,
}

impl core::fmt::Display for BodyCodecHeaderError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let msg = match self {
            BodyCodecHeaderError::Invalid => "invalid body codec",
            BodyCodecHeaderError::Duplicate => "duplicate body codec header",
        };
        f.write_str(msg)
    }
}

impl std::error::Error for BodyCodecHeaderError {}

/// Parse the [`BODY_CODEC_HEADER`] values (raw, one per header line).
///
/// Nothing reads the header yet: it is wired into request handling in a later
/// round.
///
/// Grammar: no value => `Ok(None)`; exactly one value that, after trimming
/// ASCII whitespace and ASCII-case-insensitively, equals `named` or `numeric`
/// gives that codec; any other single value is `Err(Invalid)`; two or more
/// values are `Err(Duplicate)` regardless of their content. Pure: it never
/// allocates beyond the comparison slices and never touches I/O.
pub fn parse_body_codec_header<'a>(
    values: impl IntoIterator<Item = &'a [u8]>,
) -> Result<Option<BodyCodec>, BodyCodecHeaderError> {
    let mut iter = values.into_iter();
    let first = match iter.next() {
        None => return Ok(None),
        Some(v) => v,
    };
    if iter.next().is_some() {
        return Err(BodyCodecHeaderError::Duplicate);
    }
    let trimmed = trim_ascii_ws(first);
    if trimmed.eq_ignore_ascii_case(b"named") {
        return Ok(Some(BodyCodec::Named));
    }
    if trimmed.eq_ignore_ascii_case(b"numeric") {
        return Ok(Some(BodyCodec::Numeric));
    }
    Err(BodyCodecHeaderError::Invalid)
}

/// Trim leading and trailing ASCII whitespace from a byte slice.
fn trim_ascii_ws(bytes: &[u8]) -> &[u8] {
    let is_ws = |b: u8| b.is_ascii_whitespace();
    let start = bytes.iter().position(|b| !is_ws(*b));
    let Some(start) = start else {
        return &[];
    };
    let end = bytes.len() - bytes.iter().rev().position(|b| !is_ws(*b)).unwrap();
    &bytes[start..end]
}
