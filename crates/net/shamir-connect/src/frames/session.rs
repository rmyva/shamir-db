//! Post-handshake session frames: grants, proof-carrying requests,
//! responses, and errors.

use crate::common::envelope::{ErrorEnvelope, ResponseEnvelope, ROLE_ERROR, ROLE_RESPONSE};
use crate::common::error::{Error, Result};
use crate::common::handle::{
    ConnectionNonce, Generation, GenerationNonce, SessionHandle, SessionIdentity,
};
use crate::common::msgpack_extent;
use crate::common::msgpack_reader::MsgpackReader;
pub use crate::common::proof_envelope::ProofRequestFrame;
use crate::common::proof_envelope::PROOF_ROLE_REQUEST;
use crate::common::types::TransportKind;
use crate::common::wire::RepoDictionarySnapshot;
use rmpv::Value;

use super::codec::{dictionaries_to_value, field_bin_exact, field_u64, parse_dictionaries};

/// Canonical audience string for `shamir-db` sessions.
pub const SESSION_AUDIENCE: &str = "shamir-db";

/// Canonical listener profile name for a transport kind.
pub fn listener_profile_name(kind: TransportKind) -> &'static str {
    match kind {
        TransportKind::Tcp => "tcp",
        TransportKind::WebSocket => "ws",
        TransportKind::Unix => "unix",
        TransportKind::Quic => "quic",
    }
}

/// Full post-auth session grant (server → client).
#[derive(Clone, PartialEq, Eq)]
pub struct SessionGrant {
    /// Server-side internal session identity (redacted).
    pub internal_identity: SessionIdentity,
    /// Session handle handed to the client (redacted).
    pub handle: SessionHandle,
    /// Session generation.
    pub generation: Generation,
    /// Generation nonce (redacted).
    pub generation_nonce: GenerationNonce,
    /// Connection nonce (redacted).
    pub connection_nonce: ConnectionNonce,
    /// Grant expiry in Unix nanoseconds.
    pub expires_at_ns: u64,
    /// Server query protocol version.
    pub server_query_version: u8,
    /// Authorized repo dictionary snapshots.
    pub dictionaries: Vec<RepoDictionarySnapshot>,
}

impl core::fmt::Debug for SessionGrant {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SessionGrant")
            .field("internal_identity", &"<REDACTED>")
            .field("handle", &"<REDACTED>")
            .field("generation", &self.generation)
            .field("generation_nonce", &"<REDACTED>")
            .field("connection_nonce", &"<REDACTED>")
            .field("expires_at_ns", &self.expires_at_ns)
            .field("server_query_version", &self.server_query_version)
            .field("dictionaries", &"<REDACTED>")
            .finish()
    }
}

impl SessionGrant {
    /// Encode the eight grant payload values (no frame tag).
    pub(super) fn to_values(&self) -> Result<Vec<Value>> {
        let dictionaries = dictionaries_to_value(&self.dictionaries, "session grant encode")?;
        Ok(vec![
            Value::Binary(self.internal_identity.as_bytes().to_vec()),
            Value::Binary(self.handle.as_bytes().to_vec()),
            Value::from(self.generation.as_u64()),
            Value::Binary(self.generation_nonce.as_bytes().to_vec()),
            Value::Binary(self.connection_nonce.as_bytes().to_vec()),
            Value::from(self.expires_at_ns),
            Value::from(u64::from(self.server_query_version)),
            dictionaries,
        ])
    }

    /// Decode the eight grant payload values starting at `start`.
    pub(super) fn from_values(fields: &[&[u8]], start: usize, context: &str) -> Result<Self> {
        if fields.len() < start + 8 {
            return Err(Error::Encoding(format!(
                "{context}: expected at least {} elements, found {}",
                start + 8,
                fields.len()
            )));
        }
        let internal_identity = SessionIdentity::from_bytes(field_bin_exact::<32>(
            fields[start],
            context,
            "internal_identity",
        )?);
        let handle =
            SessionHandle::from_bytes(field_bin_exact::<32>(fields[start + 1], context, "handle")?);
        let generation = Generation::from_u64(field_u64(fields[start + 2], context, "generation")?);
        let generation_nonce = GenerationNonce::from_bytes(field_bin_exact::<32>(
            fields[start + 3],
            context,
            "generation_nonce",
        )?);
        let connection_nonce = ConnectionNonce::from_bytes(field_bin_exact::<32>(
            fields[start + 4],
            context,
            "connection_nonce",
        )?);
        let expires_at_ns = field_u64(fields[start + 5], context, "expires_at_ns")?;
        let server_query_version = field_u64(fields[start + 6], context, "server_query_version")?;
        let server_query_version = u8::try_from(server_query_version).map_err(|_| {
            Error::Encoding(format!("{context}: server_query_version out of range"))
        })?;
        let dictionaries = parse_dictionaries(fields[start + 7], context)?;
        Ok(Self {
            internal_identity,
            handle,
            generation,
            generation_nonce,
            connection_nonce,
            expires_at_ns,
            server_query_version,
            dictionaries,
        })
    }
}

/// Any post-handshake session frame (proof-request, response, or error).
#[derive(Debug)]
pub enum SessionFrame {
    /// Client → server proof-carrying request (role 4).
    Request(Box<ProofRequestFrame>),
    /// Server → client success response (role 1).
    Response(ResponseEnvelope),
    /// Server → client error (role 2).
    Error(ErrorEnvelope),
}

impl SessionFrame {
    /// Encode this frame as a strict positional MessagePack array.
    pub fn encode(&self) -> Result<Vec<u8>> {
        match self {
            Self::Request(frame) => frame.to_msgpack(),
            Self::Response(env) => env.to_msgpack(),
            Self::Error(env) => env.to_msgpack(),
        }
    }

    /// Decode one strict positional session frame.
    ///
    /// Rejects trailing bytes and legacy roles 0 and 3.
    pub fn decode(buf: &[u8]) -> Result<Self> {
        match msgpack_extent::scan(buf) {
            Some(len) if len == buf.len() => {}
            Some(_) => {
                return Err(Error::Encoding(
                    "session frame: trailing bytes after the frame value".to_owned(),
                ))
            }
            None => {
                return Err(Error::Encoding(
                    "session frame: malformed, truncated, oversized or over-deep msgpack"
                        .to_owned(),
                ))
            }
        }
        let mut fields = MsgpackReader::new(buf);
        let role = fields
            .array_len()
            .filter(|len| *len > 0)
            .and_then(|_| fields.uint())
            .ok_or_else(|| {
                Error::Encoding("session frame: expected positional array".to_owned())
            })?;
        match u8::try_from(role) {
            Ok(PROOF_ROLE_REQUEST) => {
                ProofRequestFrame::from_msgpack(buf).map(|frame| Self::Request(Box::new(frame)))
            }
            Ok(ROLE_RESPONSE) => ResponseEnvelope::from_msgpack(buf).map(Self::Response),
            Ok(ROLE_ERROR) => ErrorEnvelope::from_msgpack(buf).map(Self::Error),
            _ => Err(Error::Encoding(
                "session frame: unsupported role".to_owned(),
            )),
        }
    }
}
