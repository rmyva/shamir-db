//! Session activation challenge and holder-key MAC primitives.

use zeroize::Zeroizing;

use crate::common::crypto::{hkdf_sha256, hmac_sha256, sha256};
use crate::common::domain_tags::{SESSION_ACTIVATION_HOLDER_V1, SESSION_ACTIVATION_V1};
use crate::common::error::Result;
use crate::common::time::ns;

use super::handle::SessionIdentity;
use super::transcript::{write_binding_profile, SessionBindingProfile, Transcript};

/// Length of an activation challenge in bytes.
pub const ACTIVATION_CHALLENGE_BYTES: usize = 32;

/// Lifetime of an activation challenge in nanoseconds.
pub const ACTIVATION_TTL_NS: u64 = 15 * ns::SECOND;

/// Server-issued activation challenge (redacted in `Debug`).
#[derive(Clone, PartialEq, Eq)]
pub struct ActivationChallenge {
    /// Random 32-byte challenge.
    pub challenge: [u8; ACTIVATION_CHALLENGE_BYTES],
    /// Expiry timestamp in Unix nanoseconds.
    pub expires_at_ns: u64,
}

impl core::fmt::Debug for ActivationChallenge {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ActivationChallenge")
            .field("challenge", &"<REDACTED>")
            .field("expires_at_ns", &self.expires_at_ns)
            .finish()
    }
}

/// Hash of the auth-message bytes bound into the activation transcript.
pub fn activation_transcript_hash(auth_message_bytes: &[u8]) -> [u8; 32] {
    sha256(auth_message_bytes)
}

/// Derive the activation holder key via HKDF-SHA256.
pub fn derive_activation_holder_key(
    client_key: &[u8; 32],
    transcript_hash: &[u8; 32],
) -> Result<Zeroizing<[u8; 32]>> {
    let mut out = Zeroizing::new([0u8; 32]);
    hkdf_sha256(
        client_key,
        transcript_hash,
        SESSION_ACTIVATION_HOLDER_V1,
        out.as_mut(),
    )?;
    Ok(out)
}

/// Build the canonical activation transcript.
pub fn build_activation_transcript(
    challenge: &[u8; ACTIVATION_CHALLENGE_BYTES],
    session_identity: &SessionIdentity,
    audience: &str,
    origin: Option<&str>,
    profile: &SessionBindingProfile,
) -> Vec<u8> {
    let mut t = Transcript::new(SESSION_ACTIVATION_V1);
    t.bytes(challenge)
        .bytes(session_identity.as_bytes())
        .bytes(audience.as_bytes())
        .optional_bytes(origin.map(str::as_bytes));
    write_binding_profile(&mut t, profile);
    t.finish()
}

/// Compute the activation holder MAC over `transcript`.
pub fn build_activation_mac(holder_key: &[u8; 32], transcript: &[u8]) -> [u8; 32] {
    hmac_sha256(holder_key, transcript)
}

/// Client-side activation confirmer holding only the derived holder key.
pub struct ActivationClient {
    holder_key: Zeroizing<[u8; 32]>,
}

impl core::fmt::Debug for ActivationClient {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ActivationClient")
            .field("holder_key", &"<REDACTED>")
            .finish()
    }
}

impl ActivationClient {
    /// Build from the raw SCRAM client key and transcript hash.
    pub fn new(client_key: &[u8; 32], transcript_hash: &[u8; 32]) -> Result<Self> {
        Ok(Self {
            holder_key: derive_activation_holder_key(client_key, transcript_hash)?,
        })
    }

    /// Build from the raw SCRAM client key and auth-message bytes.
    pub fn from_auth_message(client_key: &[u8; 32], auth_message_bytes: &[u8]) -> Result<Self> {
        let transcript_hash = activation_transcript_hash(auth_message_bytes);
        Self::new(client_key, &transcript_hash)
    }

    /// Produce the activation confirmation MAC for the challenge context.
    pub fn confirm(
        &self,
        challenge: &[u8; ACTIVATION_CHALLENGE_BYTES],
        session_identity: &SessionIdentity,
        audience: &str,
        origin: Option<&str>,
        profile: &SessionBindingProfile,
    ) -> [u8; 32] {
        let transcript =
            build_activation_transcript(challenge, session_identity, audience, origin, profile);
        build_activation_mac(&self.holder_key, &transcript)
    }
}
