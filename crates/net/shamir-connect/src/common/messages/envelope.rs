//! Shared post-handshake envelope types and positional codecs.
//!
//! After `auth_ok`, every request the client sends carries the bearer
//! `session_id`. The server uses it to look up the [`Session`], runs the
//! per-request validity check (spec §7.5), then dispatches the request body
//! to the application.
//!
//! Positional payload shapes:
//!
//! ```text
//! Request:  [0, bytes(32), Optional<u32>, bin(request bytes)]
//! Response: [1, Optional<u32>, bin(response bytes)]
//! Error:    [2, Optional<u32>, String]
//! Push:     [3, <existing numeric SubscriptionPush map>]
//! ```
//! Role tags are pinned in A1: request=0, response=1, error=2, push=3.

use crate::common::error::{Error, Result};
use crate::common::msgpack_reader::MsgpackReader;
use crate::common::primitives::msgpack_extent;
use crate::common::types::limits;
use serde::{Deserialize, Serialize};
use std::convert::TryInto;

/// Role id of a request envelope.
pub const ROLE_REQUEST: u8 = 0;
/// Role id of a response envelope.
pub const ROLE_RESPONSE: u8 = 1;
/// Role id of an error envelope.
pub const ROLE_ERROR: u8 = 2;
/// Role id of a push envelope.
pub const ROLE_PUSH: u8 = 3;

/// Client → server request envelope, encoded as a positional MessagePack array.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RequestEnvelope {
    /// Bearer session id from the most recent `auth_ok` / `resume_ok`.
    #[serde(with = "serde_bytes", rename = "sid")]
    pub session_id: Vec<u8>,
    /// `rid` is an unsigned 32-bit integer or nil.
    #[serde(rename = "rid", default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<u32>,
    /// Request body bytes; this wrapper does not decode or re-encode them.
    #[serde(with = "serde_bytes")]
    pub req: Vec<u8>,
}

impl RequestEnvelope {
    /// Build with a fresh request id.
    pub fn new(
        session_id: [u8; limits::SESSION_ID_BYTES],
        request_id: Option<u32>,
        req: Vec<u8>,
    ) -> Self {
        Self {
            session_id: session_id.to_vec(),
            request_id,
            req,
        }
    }

    /// Encode as the canonical positional request array.
    pub fn to_msgpack(&self) -> Result<Vec<u8>> {
        rmp_serde::to_vec(&(
            ROLE_REQUEST,
            serde_bytes::Bytes::new(&self.session_id),
            self.request_id,
            serde_bytes::Bytes::new(&self.req),
        ))
        .map_err(|e| Error::Encoding(format!("envelope encode: {e}")))
    }

    /// Decode and validate one complete positional request.
    ///
    /// Strictly refuses maps, invalid lengths, invalid roles, and trailing bytes.
    pub fn from_msgpack(buf: &[u8]) -> Result<Self> {
        require_single_value_msgpack("envelope decode", buf)?;
        let mut fields = MsgpackReader::new(buf);
        if fields.array_len() != Some(4) {
            return Err(Error::Encoding("envelope decode: invalid array".to_owned()));
        }
        if fields.uint() != Some(u64::from(ROLE_REQUEST)) {
            return Err(Error::Encoding("envelope decode: wrong role".to_owned()));
        }
        let session_id = fields
            .bin()
            .ok_or_else(|| Error::Encoding("envelope decode: sid must be bin".to_owned()))?
            .to_vec();
        let request_id = decode_rid(&mut fields)?;
        let req = fields
            .bin()
            .ok_or_else(|| Error::Encoding("envelope decode: req must be bin".to_owned()))?
            .to_vec();
        Ok(Self {
            session_id,
            request_id,
            req,
        })
    }

    /// Return the session id as a fixed-size array, validating length.
    pub fn session_id_array(&self) -> Result<[u8; limits::SESSION_ID_BYTES]> {
        if self.session_id.len() != limits::SESSION_ID_BYTES {
            return Err(Error::InvalidInput("envelope: session_id wrong length"));
        }
        let mut out = [0u8; limits::SESSION_ID_BYTES];
        out.copy_from_slice(&self.session_id);
        Ok(out)
    }
}

/// Borrowed request envelope for positional encoding.
///
/// `req` bytes are already encoded; this wrapper does not modify the body.
///
/// ```rust,ignore
/// let sid: [u8; 32] = /* from auth_ok */;
/// let body = b"...";
/// let envelope = RequestEnvelopeRef {
///     session_id: &sid,
///     request_id: Some(42),
///     req: body,
/// };
/// let bytes = envelope.to_msgpack()?;
/// ```
///
/// Wire format identical to [`RequestEnvelope`].
#[derive(Debug, Serialize)]
pub struct RequestEnvelopeRef<'a> {
    /// `sid` as raw session bytes.
    #[serde(with = "serde_bytes", rename = "sid")]
    pub session_id: &'a [u8; limits::SESSION_ID_BYTES],
    /// `rid` is an unsigned 32-bit integer or nil.
    #[serde(rename = "rid", default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<u32>,
    /// Request body bytes; this wrapper does not decode or re-encode them.
    #[serde(with = "serde_bytes")]
    pub req: &'a [u8],
}

impl<'a> RequestEnvelopeRef<'a> {
    /// Encode one request array without re-encoding the body bytes.
    pub fn to_msgpack(&self) -> Result<Vec<u8>> {
        rmp_serde::to_vec(&(
            ROLE_REQUEST,
            serde_bytes::Bytes::new(self.session_id),
            self.request_id,
            serde_bytes::Bytes::new(self.req),
        ))
        .map_err(|e| Error::Encoding(format!("envelope ref encode: {e}")))
    }
}

/// Decoded positional request fields for dispatch.
#[derive(Debug)]
pub struct RequestEnvelopeView {
    /// Session id bytes (`sid`).
    pub session_id: Vec<u8>,
    /// `rid` is an unsigned 32-bit integer or nil.
    pub request_id: Option<u32>,
    /// Request bytes. The body is not decoded or re-encoded here.
    pub req: Vec<u8>,
}

fn decode_rid(fields: &mut MsgpackReader<'_>) -> Result<Option<u32>> {
    if fields.nil() {
        return Ok(None);
    }
    fields
        .uint()
        .and_then(|rid| u32::try_from(rid).ok())
        .map(Some)
        .ok_or_else(|| Error::Encoding("envelope decode: invalid rid".to_owned()))
}

/// Strict positional decoders require one complete MessagePack value.
/// `rmp_serde::from_slice` stops after the first value and silently
/// ignores appended bytes, so the full-consumption check runs the bounded,
/// non-allocating, iterative extent scanner
/// ([`msgpack_extent::scan`]) over the same input before the decode —
/// no `Cursor`, no `IgnoredAny`, no payload copy. Malformed, truncated,
/// reserved-marker or over-sized (> [`msgpack_extent::DEFAULT_MAX_INPUT`])
/// input is refused.
fn require_single_value_msgpack(context: &str, buf: &[u8]) -> Result<()> {
    match msgpack_extent::scan(buf) {
        Some(len) if len == buf.len() => Ok(()),
        Some(_) => Err(Error::Encoding(format!(
            "{context}: trailing bytes after the envelope value"
        ))),
        None => Err(Error::Encoding(format!(
            "{context}: malformed, truncated, oversized or over-deep msgpack"
        ))),
    }
}

impl RequestEnvelopeView {
    /// Decode one strict positional request envelope.
    ///
    /// Refuses trailing bytes, named maps, and non-request roles.
    pub fn from_msgpack(buf: &[u8]) -> Result<Self> {
        let decoded = RequestEnvelope::from_msgpack(buf)?;
        Ok(Self {
            session_id: decoded.session_id,
            request_id: decoded.request_id,
            req: decoded.req,
        })
    }

    /// The session id as a fixed-size array; fails on a wrong length.
    pub fn session_id_array(&self) -> Result<[u8; limits::SESSION_ID_BYTES]> {
        self.session_id
            .as_slice()
            .try_into()
            .map_err(|_| Error::InvalidInput("envelope: session_id wrong length"))
    }
}

/// Server → client positional success envelope.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResponseEnvelope {
    /// Correlation id of the request this answers.
    #[serde(rename = "rid", default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<u32>,
    /// Application-level response bytes held in a MessagePack bin.
    #[serde(with = "serde_bytes")]
    pub res: Vec<u8>,
}

impl ResponseEnvelope {
    /// Build a success response.
    pub fn ok(request_id: Option<u32>, res: Vec<u8>) -> Self {
        Self { request_id, res }
    }

    /// Encode the response role and payload as a positional array.
    pub fn to_msgpack(&self) -> Result<Vec<u8>> {
        rmp_serde::to_vec(&(
            ROLE_RESPONSE,
            self.request_id,
            serde_bytes::Bytes::new(&self.res),
        ))
        .map_err(|e| Error::Encoding(format!("response encode: {e}")))
    }

    /// Decode one strict positional response envelope.
    pub fn from_msgpack(buf: &[u8]) -> Result<Self> {
        require_single_value_msgpack("response decode", buf)?;
        let mut fields = MsgpackReader::new(buf);
        if fields.array_len() != Some(3) {
            return Err(Error::Encoding("response decode: invalid array".to_owned()));
        }
        if fields.uint() != Some(u64::from(ROLE_RESPONSE)) {
            return Err(Error::Encoding("response decode: wrong role".to_owned()));
        }
        let request_id = decode_rid(&mut fields)?;
        let res = fields
            .bin()
            .ok_or_else(|| Error::Encoding("response decode: res must be bin".to_owned()))?
            .to_vec();
        Ok(Self { request_id, res })
    }
}

/// Server → client positional error envelope.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ErrorEnvelope {
    /// Echoes the request id if present.
    #[serde(rename = "rid", default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<u32>,
    /// Error text.
    pub error: String,
}

impl ErrorEnvelope {
    /// Build an error envelope.
    pub fn new(request_id: Option<u32>, error: impl Into<String>) -> Self {
        Self {
            request_id,
            error: error.into(),
        }
    }

    /// Encode the error role and payload as a positional array.
    pub fn to_msgpack(&self) -> Result<Vec<u8>> {
        rmp_serde::to_vec(&(ROLE_ERROR, self.request_id, self.error.as_str()))
            .map_err(|e| Error::Encoding(format!("error encode: {e}")))
    }

    /// Decode one strict positional error envelope.
    pub fn from_msgpack(buf: &[u8]) -> Result<Self> {
        require_single_value_msgpack("error decode", buf)?;
        let mut fields = MsgpackReader::new(buf);
        if fields.array_len() != Some(3) {
            return Err(Error::Encoding("error decode: invalid array".to_owned()));
        }
        if fields.uint() != Some(u64::from(ROLE_ERROR)) {
            return Err(Error::Encoding("error decode: wrong role".to_owned()));
        }
        let request_id = decode_rid(&mut fields)?;
        let error = fields
            .str()
            .ok_or_else(|| Error::Encoding("error decode: error must be string".to_owned()))?
            .to_owned();
        Ok(Self { request_id, error })
    }
}
