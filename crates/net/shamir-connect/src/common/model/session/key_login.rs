//! Key-based login hello, challenge, proof, and receipt transcripts.

use crate::common::crypto::{ed25519_verify_strict, sha256};
use crate::common::domain_tags::{
    KEY_LOGIN_CHALLENGE_V1, KEY_LOGIN_CREDENTIAL_PROOF_V1, KEY_LOGIN_HELLO_V1,
    KEY_LOGIN_RECEIPT_V1, KEY_LOGIN_SESSION_KEY_V1,
};
use crate::common::time::ns;
use crate::common::wire::ChallengeRotationPayload;

use super::credential::{CredentialAlgorithm, HolderProof, UserPublicKey, UserSignature};
use super::handle::{SessionHandle, SessionIdentity};
use super::transcript::{write_binding_profile, SessionBindingProfile, Transcript};

/// Lifetime of a key-login challenge in nanoseconds.
pub const KEY_LOGIN_CHALLENGE_TTL_NS: u64 = 15 * ns::SECOND;

/// Length of a key-login challenge identifier in bytes.
pub const KEY_LOGIN_CHALLENGE_ID_BYTES: usize = 16;

/// Canonical `host:port` a client signs for the endpoint it dialled:
/// lowercase host, IPv6 literals bracketed. The TS client's
/// `canonicalAuthorityFor` is the same rule.
pub fn canonical_authority(host: &str, port: u16) -> String {
    let host = host.to_ascii_lowercase();
    let host = host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(&host);
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Client's key-login hello payload.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct KeyLoginHello {
    /// Account username.
    pub username: String,
    /// Credential key identifier.
    pub kid: String,
    /// User credential algorithm.
    pub algorithm: CredentialAlgorithm,
    /// Client nonce.
    pub client_nonce: [u8; 32],
    /// Intended audience.
    pub audience: String,
    /// Ephemeral session-signing public key.
    pub session_signing_key: UserPublicKey,
}

/// Server/connection context bound into the hello transcript.
#[derive(Clone, PartialEq, Eq)]
pub struct KeyLoginContext {
    /// Server identity public key.
    pub server_identity_key: [u8; 32],
    /// Server identity key version.
    pub server_identity_version: u64,
    /// Connection nonce.
    pub connection_nonce: [u8; 32],
    /// Canonical authority string.
    pub canonical_authority: String,
    /// Optional origin.
    pub origin: Option<String>,
    /// Session binding profile.
    pub binding: SessionBindingProfile,
}

impl core::fmt::Debug for KeyLoginContext {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("KeyLoginContext")
            .field("server_identity_key", &self.server_identity_key)
            .field("server_identity_version", &self.server_identity_version)
            .field("connection_nonce", &"<REDACTED>")
            .field("canonical_authority", &self.canonical_authority)
            .field("origin", &self.origin)
            .field("binding", &self.binding)
            .finish()
    }
}

/// Server's key-login challenge.
#[derive(Clone, PartialEq, Eq)]
pub struct KeyLoginChallenge {
    /// Server nonce.
    pub server_nonce: [u8; 32],
    /// Challenge identifier.
    pub challenge_id: [u8; KEY_LOGIN_CHALLENGE_ID_BYTES],
    /// Expiry timestamp in Unix nanoseconds.
    pub expires_at_ns: u64,
    /// Server identity public key.
    pub server_identity_key: [u8; 32],
    /// Server identity key version.
    pub server_identity_version: u64,
    /// Optional identity rotation chain payload.
    pub challenge_rotation: Option<ChallengeRotationPayload>,
    /// Ed25519 signature over the challenge transcript.
    pub challenge_sig: [u8; 64],
}

impl core::fmt::Debug for KeyLoginChallenge {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("KeyLoginChallenge")
            .field("server_nonce", &"<REDACTED>")
            .field("challenge_id", &"<REDACTED>")
            .field("expires_at_ns", &self.expires_at_ns)
            .field("server_identity_key", &self.server_identity_key)
            .field("server_identity_version", &self.server_identity_version)
            .field("challenge_rotation", &self.challenge_rotation)
            .field("challenge_sig", &"<REDACTED>")
            .finish()
    }
}

/// Client's key-login proofs bound to the challenge transcript.
#[derive(Clone, PartialEq, Eq)]
pub struct KeyLoginClientProofs {
    /// Credential proof (user-key signature).
    pub credential_proof: UserSignature,
    /// Session-key holder proof.
    pub session_key_proof: HolderProof,
    /// Server identity public key.
    pub server_identity_key: [u8; 32],
    /// Challenge transcript hash.
    pub challenge_transcript_hash: [u8; 32],
}

impl core::fmt::Debug for KeyLoginClientProofs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("KeyLoginClientProofs")
            .field("credential_proof", &"<REDACTED>")
            .field("session_key_proof", &"<REDACTED>")
            .field("server_identity_key", &self.server_identity_key)
            .field("challenge_transcript_hash", &self.challenge_transcript_hash)
            .finish()
    }
}

/// Server's key-login receipt.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct KeyLoginGrant {
    /// Account username.
    pub username: String,
    /// Credential key identifier.
    pub kid: String,
    /// Ephemeral session-signing public key.
    pub session_signing_key: UserPublicKey,
    /// Intended audience.
    pub audience: String,
    /// Server identity public key.
    pub server_identity_key: [u8; 32],
    /// Server identity key version.
    pub server_identity_version: u64,
    /// Challenge transcript hash.
    pub challenge_transcript_hash: [u8; 32],
}

/// Build the key-login hello transcript.
///
/// Layout: tag `KEY_LOGIN_HELLO_V1`, then `bytes(username)`, `bytes(kid)`,
/// `u8(algorithm)`, `bytes(client_nonce)`, `bytes(audience)`,
/// `bytes(session_signing_key)`, `bytes(server_identity_key)`,
/// `u64(server_identity_version)`, `bytes(connection_nonce)`,
/// `bytes(canonical_authority)`, `optional_bytes(origin)`, then the binding
/// profile (`bytes(listener_profile)`, `u8(transport_kind)`,
/// `u8(binding_mode)`, `bytes(tls_exporter_or_zeros)`).
pub fn build_key_login_hello_transcript(
    hello: &KeyLoginHello,
    context: &KeyLoginContext,
) -> Vec<u8> {
    let mut t = Transcript::new(KEY_LOGIN_HELLO_V1);
    t.bytes(hello.username.as_bytes())
        .bytes(hello.kid.as_bytes())
        .u8(hello.algorithm.as_u8())
        .bytes(&hello.client_nonce)
        .bytes(hello.audience.as_bytes())
        .bytes(hello.session_signing_key.as_bytes())
        .bytes(&context.server_identity_key)
        .u64(context.server_identity_version)
        .bytes(&context.connection_nonce)
        .bytes(context.canonical_authority.as_bytes())
        .optional_bytes(context.origin.as_deref().map(str::as_bytes));
    write_binding_profile(&mut t, &context.binding);
    t.finish()
}

/// Build the key-login challenge transcript.
///
/// Layout: tag `KEY_LOGIN_CHALLENGE_V1`, then
/// `bytes(sha256(hello_transcript))`, `bytes(server_nonce)`,
/// `bytes(challenge_id)`, `u64(expires_at_ns)`.
pub fn build_key_login_challenge_transcript(
    hello_transcript: &[u8],
    server_nonce: &[u8; 32],
    challenge_id: &[u8; KEY_LOGIN_CHALLENGE_ID_BYTES],
    expires_at_ns: u64,
) -> Vec<u8> {
    let hello_hash = sha256(hello_transcript);
    let mut t = Transcript::new(KEY_LOGIN_CHALLENGE_V1);
    t.bytes(&hello_hash)
        .bytes(server_nonce)
        .bytes(challenge_id)
        .u64(expires_at_ns);
    t.finish()
}

/// Build the credential-proof transcript from the challenge transcript.
///
/// Layout: tag `KEY_LOGIN_CREDENTIAL_PROOF_V1`, then
/// `bytes(sha256(challenge_transcript))`.
pub fn build_key_login_credential_proof_transcript(challenge_transcript: &[u8]) -> Vec<u8> {
    let challenge_hash = sha256(challenge_transcript);
    let mut t = Transcript::new(KEY_LOGIN_CREDENTIAL_PROOF_V1);
    t.bytes(&challenge_hash);
    t.finish()
}

/// Build the session-key proof transcript from the challenge transcript.
///
/// Layout: tag `KEY_LOGIN_SESSION_KEY_V1`, then
/// `bytes(sha256(challenge_transcript))`.
pub fn build_key_login_session_key_transcript(challenge_transcript: &[u8]) -> Vec<u8> {
    let challenge_hash = sha256(challenge_transcript);
    let mut t = Transcript::new(KEY_LOGIN_SESSION_KEY_V1);
    t.bytes(&challenge_hash);
    t.finish()
}

/// Build the key-login receipt transcript.
///
/// Layout: tag `KEY_LOGIN_RECEIPT_V1`, then
/// `bytes(challenge_transcript_hash)`, `bytes(handle)`,
/// `bytes(internal_identity)`, `u64(generation)`, `bytes(generation_nonce)`.
pub fn build_key_login_receipt_transcript(
    challenge_transcript_hash: &[u8; 32],
    handle: &SessionHandle,
    internal_identity: &SessionIdentity,
    generation: u64,
    generation_nonce: &[u8; 32],
) -> Vec<u8> {
    let mut t = Transcript::new(KEY_LOGIN_RECEIPT_V1);
    t.bytes(challenge_transcript_hash)
        .bytes(handle.as_bytes())
        .bytes(internal_identity.as_bytes())
        .u64(generation)
        .bytes(generation_nonce);
    t.finish()
}

/// Verify the server's Ed25519 signature over a receipt transcript.
pub fn verify_key_login_receipt(
    server_identity_key: &[u8; 32],
    transcript: &[u8],
    signature: &[u8; 64],
) -> bool {
    ed25519_verify_strict(server_identity_key, transcript, signature)
}
