//! Session reconnection challenge and proof builders.

use crate::common::crypto::{ed25519_verify_strict, sha256};
use crate::common::domain_tags::{SESSION_RECONNECT_CHALLENGE_V1, SESSION_RECONNECT_PROOF_V1};
use crate::common::handle::{HandleDigest, SessionHandle};
use crate::common::time::ns;
use crate::common::transcript::{SessionBindingProfile, Transcript};

/// Reconnect challenge lifetime in nanoseconds.
pub const RECONNECT_CHALLENGE_TTL_NS: u64 = 15 * ns::SECOND;

/// Client request to reconnect an existing session family.
#[derive(Clone)]
pub struct ReconnectRequest {
    /// Live session handle of the family.
    pub handle: SessionHandle,
    /// Client nonce.
    pub client_nonce: [u8; 32],
    /// Target audience.
    pub audience: String,
    /// Optional origin.
    pub origin: Option<String>,
    /// Channel binding profile.
    pub binding: SessionBindingProfile,
    /// Server identity key version the client claims; never signed.
    pub server_identity_version: u64,
}

impl core::fmt::Debug for ReconnectRequest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ReconnectRequest")
            .field("handle", &"<REDACTED>")
            .field("client_nonce", &"<REDACTED>")
            .field("audience", &self.audience)
            .field("origin", &self.origin)
            .field("binding", &self.binding)
            .field("server_identity_version", &self.server_identity_version)
            .finish()
    }
}

/// Server reconnect challenge over the live family generation.
#[derive(Clone, PartialEq, Eq)]
pub struct ReconnectChallenge {
    /// Digest of the live session handle.
    pub handle_digest: HandleDigest,
    /// Live generation number.
    pub generation: u64,
    /// Live generation nonce.
    pub generation_nonce: [u8; 32],
    /// Client nonce echoed from the request.
    pub client_nonce: [u8; 32],
    /// Fresh server nonce.
    pub server_nonce: [u8; 32],
    /// Connection nonce the new generation will use.
    pub new_connection_nonce: [u8; 32],
    /// Target audience.
    pub audience: String,
    /// Optional origin.
    pub origin: Option<String>,
    /// Channel binding profile.
    pub binding: SessionBindingProfile,
    /// Server identity public key.
    pub server_identity_key: [u8; 32],
    /// Server identity key version.
    pub server_identity_version: u64,
    /// Expiry timestamp in Unix nanoseconds.
    pub expires_at_ns: u64,
    /// Ed25519 signature over the challenge transcript.
    pub challenge_sig: [u8; 64],
}

impl core::fmt::Debug for ReconnectChallenge {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ReconnectChallenge")
            .field("handle_digest", &"<REDACTED>")
            .field("generation", &self.generation)
            .field("generation_nonce", &"<REDACTED>")
            .field("client_nonce", &"<REDACTED>")
            .field("server_nonce", &"<REDACTED>")
            .field("new_connection_nonce", &"<REDACTED>")
            .field("audience", &self.audience)
            .field("origin", &self.origin)
            .field("binding", &self.binding)
            .field("server_identity_key", &"<REDACTED>")
            .field("server_identity_version", &self.server_identity_version)
            .field("expires_at_ns", &self.expires_at_ns)
            .field("challenge_sig", &"<REDACTED>")
            .finish()
    }
}

/// Build the reconnect challenge transcript.
///
/// Layout: tag `SESSION_RECONNECT_CHALLENGE_V1`, then
/// `bytes(handle_digest)`, `u64(generation)`, `bytes(generation_nonce)`,
/// `bytes(client_nonce)`, `bytes(server_nonce)`,
/// `bytes(new_connection_nonce)`, `bytes(audience)`,
/// `optional_bytes(origin)`, `bytes(binding.listener_profile)`,
/// `u8(binding.transport_kind)`, `u8(binding.binding_mode)`,
/// `bytes(binding.tls_exporter_or_zeros)`, `bytes(server_identity_key)`,
/// `u64(server_identity_version)`, `u64(expires_at_ns)`.
/// The `challenge_sig` field is NOT part of the transcript.
pub fn build_reconnect_challenge_transcript(challenge: &ReconnectChallenge) -> Vec<u8> {
    let mut t = Transcript::new(SESSION_RECONNECT_CHALLENGE_V1);
    t.bytes(challenge.handle_digest.as_bytes())
        .u64(challenge.generation)
        .bytes(&challenge.generation_nonce)
        .bytes(&challenge.client_nonce)
        .bytes(&challenge.server_nonce)
        .bytes(&challenge.new_connection_nonce)
        .bytes(challenge.audience.as_bytes())
        .optional_bytes(challenge.origin.as_deref().map(str::as_bytes));
    t.bytes(challenge.binding.listener_profile.as_bytes())
        .u8(challenge.binding.transport_kind.as_u8())
        .u8(challenge.binding.binding_mode.as_u8())
        .bytes(&challenge.binding.tls_exporter_or_zeros);
    t.bytes(&challenge.server_identity_key)
        .u64(challenge.server_identity_version)
        .u64(challenge.expires_at_ns);
    t.finish()
}

/// Build the reconnect proof transcript from the challenge transcript.
///
/// Layout: tag `SESSION_RECONNECT_PROOF_V1`, then
/// `bytes(sha256(challenge_transcript))`.
pub fn build_reconnect_proof_transcript(challenge_transcript: &[u8]) -> Vec<u8> {
    let challenge_hash = sha256(challenge_transcript);
    let mut t = Transcript::new(SESSION_RECONNECT_PROOF_V1);
    t.bytes(&challenge_hash);
    t.finish()
}

/// Verify the server's Ed25519 signature over a reconnect challenge.
pub fn verify_reconnect_challenge(challenge: &ReconnectChallenge) -> bool {
    let transcript = build_reconnect_challenge_transcript(challenge);
    ed25519_verify_strict(
        &challenge.server_identity_key,
        &transcript,
        &challenge.challenge_sig,
    )
}
