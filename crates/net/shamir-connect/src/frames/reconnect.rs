//! Numeric positional frames for the session reconnect (resume) handshake.
//!
//! These frames mirror the wire directly with plain fields; the server and
//! client layers convert to and from their lane-2 payload types so this
//! module stays free of server-only dependencies.

use crate::common::credential::HolderProof;
use crate::common::error::Result;
use crate::common::handle::{HandleDigest, SessionHandle};
use crate::common::types::{BindingMode, TransportKind};
use rmpv::Value;

use super::codec::{
    decode_fields, encode_fields, expect_tag, field_bin, field_bin_exact, field_opt_str, field_str,
    field_u64, field_u8,
};
use super::session::SessionGrant;

/// Frame tag of the client reconnect request.
pub const RECONNECT_REQUEST_TAG: u8 = 0x30;
/// Frame tag of the server reconnect challenge.
pub const RECONNECT_CHALLENGE_TAG: u8 = 0x31;
/// Frame tag of the client reconnect proof.
pub const RECONNECT_PROOF_TAG: u8 = 0x32;
/// Frame tag of the server reconnect grant.
pub const RECONNECT_GRANT_TAG: u8 = 0x33;

/// Element count of the reconnect request frame array.
const REQUEST_LEN: usize = 10;
/// Element count of the reconnect challenge frame array.
const CHALLENGE_LEN: usize = 17;
/// Element count of the reconnect proof frame array.
const PROOF_LEN: usize = 2;
/// Element count of the reconnect grant frame array (tag + 8 grant).
const GRANT_LEN: usize = 9;

/// Client → server reconnect request frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectRequestFrame {
    /// Handle of the session being resumed.
    pub handle: SessionHandle,
    /// Fresh client nonce.
    pub client_nonce: [u8; 32],
    /// Intended audience.
    pub audience: String,
    /// Optional origin.
    pub origin: Option<String>,
    /// Listener profile name the client connected to.
    pub listener_profile: String,
    /// Transport kind.
    pub transport_kind: TransportKind,
    /// Channel binding mode.
    pub binding_mode: BindingMode,
    /// TLS exporter bytes, or all zeros when unavailable.
    pub tls_exporter_or_zeros: [u8; 32],
    /// Server identity key version the client pinned.
    pub server_identity_version: u64,
}

impl ReconnectRequestFrame {
    /// Encode as a strict positional MessagePack array.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let origin = match &self.origin {
            None => Value::Nil,
            Some(text) => Value::from(text.as_str()),
        };
        encode_fields(&[
            Value::from(u64::from(RECONNECT_REQUEST_TAG)),
            Value::Binary(self.handle.as_bytes().to_vec()),
            Value::Binary(self.client_nonce.to_vec()),
            Value::from(self.audience.as_str()),
            origin,
            Value::from(self.listener_profile.as_str()),
            Value::from(u64::from(self.transport_kind.as_u8())),
            Value::from(u64::from(self.binding_mode.as_u8())),
            Value::Binary(self.tls_exporter_or_zeros.to_vec()),
            Value::from(self.server_identity_version),
        ])
    }

    /// Decode one strict positional reconnect request frame.
    pub fn decode(buf: &[u8]) -> Result<Self> {
        let fields = decode_fields(buf, "reconnect request", REQUEST_LEN)?;
        expect_tag(&fields, RECONNECT_REQUEST_TAG, "reconnect request")?;
        Ok(Self {
            handle: SessionHandle::from_bytes(field_bin_exact::<32>(
                fields[1],
                "reconnect request",
                "handle",
            )?),
            client_nonce: field_bin_exact::<32>(fields[2], "reconnect request", "client_nonce")?,
            audience: field_str(fields[3], "reconnect request", "audience")?,
            origin: field_opt_str(fields[4], "reconnect request", "origin")?,
            listener_profile: field_str(fields[5], "reconnect request", "listener_profile")?,
            transport_kind: TransportKind::from_u8(field_u8(
                fields[6],
                "reconnect request",
                "transport_kind",
            )?)?,
            binding_mode: BindingMode::from_u8(field_u8(
                fields[7],
                "reconnect request",
                "binding_mode",
            )?)?,
            tls_exporter_or_zeros: field_bin_exact::<32>(
                fields[8],
                "reconnect request",
                "tls_exporter_or_zeros",
            )?,
            server_identity_version: field_u64(
                fields[9],
                "reconnect request",
                "server_identity_version",
            )?,
        })
    }
}

/// Server → client reconnect challenge frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectChallengeFrame {
    /// Digest of the session handle being resumed.
    pub handle_digest: HandleDigest,
    /// Session generation.
    pub generation: u64,
    /// Generation nonce.
    pub generation_nonce: [u8; 32],
    /// Client nonce echoed from the request.
    pub client_nonce: [u8; 32],
    /// Fresh server nonce.
    pub server_nonce: [u8; 32],
    /// New connection nonce for the resumed session.
    pub new_connection_nonce: [u8; 32],
    /// Intended audience.
    pub audience: String,
    /// Optional origin.
    pub origin: Option<String>,
    /// Listener profile name.
    pub listener_profile: String,
    /// Transport kind.
    pub transport_kind: TransportKind,
    /// Channel binding mode.
    pub binding_mode: BindingMode,
    /// TLS exporter bytes, or all zeros when unavailable.
    pub tls_exporter_or_zeros: [u8; 32],
    /// Server identity public key.
    pub server_identity_key: [u8; 32],
    /// Server identity key version.
    pub server_identity_version: u64,
    /// Expiry timestamp in Unix nanoseconds.
    pub expires_at_ns: u64,
    /// Ed25519 signature over the reconnect challenge transcript.
    pub challenge_sig: [u8; 64],
}

impl ReconnectChallengeFrame {
    /// Encode as a strict positional MessagePack array.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let origin = match &self.origin {
            None => Value::Nil,
            Some(text) => Value::from(text.as_str()),
        };
        encode_fields(&[
            Value::from(u64::from(RECONNECT_CHALLENGE_TAG)),
            Value::Binary(self.handle_digest.as_bytes().to_vec()),
            Value::from(self.generation),
            Value::Binary(self.generation_nonce.to_vec()),
            Value::Binary(self.client_nonce.to_vec()),
            Value::Binary(self.server_nonce.to_vec()),
            Value::Binary(self.new_connection_nonce.to_vec()),
            Value::from(self.audience.as_str()),
            origin,
            Value::from(self.listener_profile.as_str()),
            Value::from(u64::from(self.transport_kind.as_u8())),
            Value::from(u64::from(self.binding_mode.as_u8())),
            Value::Binary(self.tls_exporter_or_zeros.to_vec()),
            Value::Binary(self.server_identity_key.to_vec()),
            Value::from(self.server_identity_version),
            Value::from(self.expires_at_ns),
            Value::Binary(self.challenge_sig.to_vec()),
        ])
    }

    /// Decode one strict positional reconnect challenge frame.
    pub fn decode(buf: &[u8]) -> Result<Self> {
        let fields = decode_fields(buf, "reconnect challenge", CHALLENGE_LEN)?;
        expect_tag(&fields, RECONNECT_CHALLENGE_TAG, "reconnect challenge")?;
        Ok(Self {
            handle_digest: HandleDigest::from_bytes(field_bin_exact::<32>(
                fields[1],
                "reconnect challenge",
                "handle_digest",
            )?),
            generation: field_u64(fields[2], "reconnect challenge", "generation")?,
            generation_nonce: field_bin_exact::<32>(
                fields[3],
                "reconnect challenge",
                "generation_nonce",
            )?,
            client_nonce: field_bin_exact::<32>(fields[4], "reconnect challenge", "client_nonce")?,
            server_nonce: field_bin_exact::<32>(fields[5], "reconnect challenge", "server_nonce")?,
            new_connection_nonce: field_bin_exact::<32>(
                fields[6],
                "reconnect challenge",
                "new_connection_nonce",
            )?,
            audience: field_str(fields[7], "reconnect challenge", "audience")?,
            origin: field_opt_str(fields[8], "reconnect challenge", "origin")?,
            listener_profile: field_str(fields[9], "reconnect challenge", "listener_profile")?,
            transport_kind: TransportKind::from_u8(field_u8(
                fields[10],
                "reconnect challenge",
                "transport_kind",
            )?)?,
            binding_mode: BindingMode::from_u8(field_u8(
                fields[11],
                "reconnect challenge",
                "binding_mode",
            )?)?,
            tls_exporter_or_zeros: field_bin_exact::<32>(
                fields[12],
                "reconnect challenge",
                "tls_exporter_or_zeros",
            )?,
            server_identity_key: field_bin_exact::<32>(
                fields[13],
                "reconnect challenge",
                "server_identity_key",
            )?,
            server_identity_version: field_u64(
                fields[14],
                "reconnect challenge",
                "server_identity_version",
            )?,
            expires_at_ns: field_u64(fields[15], "reconnect challenge", "expires_at_ns")?,
            challenge_sig: field_bin_exact::<64>(
                fields[16],
                "reconnect challenge",
                "challenge_sig",
            )?,
        })
    }
}

/// Client → server reconnect proof frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectProofFrame {
    /// Holder proof over the reconnect proof transcript.
    pub proof: HolderProof,
}

impl ReconnectProofFrame {
    /// Encode as a strict positional MessagePack array.
    pub fn encode(&self) -> Result<Vec<u8>> {
        encode_fields(&[
            Value::from(u64::from(RECONNECT_PROOF_TAG)),
            Value::Binary(self.proof.encode()),
        ])
    }

    /// Decode one strict positional reconnect proof frame.
    pub fn decode(buf: &[u8]) -> Result<Self> {
        let fields = decode_fields(buf, "reconnect proof", PROOF_LEN)?;
        expect_tag(&fields, RECONNECT_PROOF_TAG, "reconnect proof")?;
        let proof = HolderProof::decode(&field_bin(fields[1], "reconnect proof", "proof")?)?;
        Ok(Self { proof })
    }
}

/// Server → client reconnect grant frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectGrantFrame {
    /// Session grant carried in the same frame.
    pub session: SessionGrant,
}

impl ReconnectGrantFrame {
    /// Encode as a strict positional MessagePack array.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut fields = vec![Value::from(u64::from(RECONNECT_GRANT_TAG))];
        fields.extend(self.session.to_values()?);
        encode_fields(&fields)
    }

    /// Decode one strict positional reconnect grant frame.
    pub fn decode(buf: &[u8]) -> Result<Self> {
        let fields = decode_fields(buf, "reconnect grant", GRANT_LEN)?;
        expect_tag(&fields, RECONNECT_GRANT_TAG, "reconnect grant")?;
        Ok(Self {
            session: SessionGrant::from_values(&fields, 1, "reconnect grant")?,
        })
    }
}
