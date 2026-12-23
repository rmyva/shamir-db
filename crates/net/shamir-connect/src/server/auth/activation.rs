//! Server-side SCRAM session activation state machine.

use zeroize::Zeroizing;

use crate::common::activation::{
    activation_transcript_hash, build_activation_mac, build_activation_transcript,
    derive_activation_holder_key, ActivationChallenge, ACTIVATION_TTL_NS,
};
use crate::common::credential::HolderVerifier;
use crate::common::crypto::{constant_time_eq, try_random_array};
use crate::common::error::{Error, Result};
use crate::common::handle::SessionIdentity;
use crate::common::transcript::SessionBindingProfile;

struct PendingActivation {
    challenge: [u8; 32],
    expected_mac: [u8; 32],
    holder_key: Zeroizing<[u8; 32]>,
    expires_at_ns: u64,
}

/// Single in-flight server state for SCRAM session activation.
pub struct ActivationServer {
    pending: Option<PendingActivation>,
}

impl core::fmt::Debug for ActivationServer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ActivationServer")
            .field("pending", &"<REDACTED>")
            .finish()
    }
}

impl Default for ActivationServer {
    fn default() -> Self {
        Self::new()
    }
}

/// Binding inputs covered by the activation confirmation MAC.
pub struct ActivationBinding<'a> {
    /// Session internal identity.
    pub session_identity: &'a SessionIdentity,
    /// Target audience.
    pub audience: &'a str,
    /// Optional origin.
    pub origin: Option<&'a str>,
    /// Channel binding profile.
    pub profile: &'a SessionBindingProfile,
}

impl ActivationServer {
    /// Create an idle activation server state machine.
    pub fn new() -> Self {
        Self { pending: None }
    }

    /// Whether a pending activation challenge is stored.
    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Begin an activation attempt and issue a fresh challenge.
    ///
    /// A second `begin` invalidates any prior pending challenge.
    pub fn begin(
        &mut self,
        client_key: &[u8; 32],
        auth_message_bytes: &[u8],
        binding: &ActivationBinding<'_>,
        now_ns: u64,
    ) -> Result<ActivationChallenge> {
        let transcript_hash = activation_transcript_hash(auth_message_bytes);
        let holder_key = derive_activation_holder_key(client_key, &transcript_hash)?;

        let mut challenge = [0u8; 32];
        let mut have_challenge = false;
        for _ in 0..2 {
            let candidate = try_random_array::<32>()?;
            if candidate.iter().any(|&b| b != 0) {
                challenge = candidate;
                have_challenge = true;
                break;
            }
        }
        if !have_challenge {
            return Err(Error::InvalidInput("all-zero activation challenge"));
        }

        let expires_at_ns = now_ns.saturating_add(ACTIVATION_TTL_NS);
        let transcript = build_activation_transcript(
            &challenge,
            binding.session_identity,
            binding.audience,
            binding.origin,
            binding.profile,
        );
        let expected_mac = build_activation_mac(&holder_key, &transcript);

        self.pending = Some(PendingActivation {
            challenge,
            expected_mac,
            holder_key,
            expires_at_ns,
        });

        Ok(ActivationChallenge {
            challenge,
            expires_at_ns,
        })
    }

    /// Confirm an activation challenge with the client's holder MAC.
    ///
    /// The pending challenge is consumed on every call after `begin`, even
    /// when confirmation fails (single-use / replay resistant). On success
    /// returns the matching holder verifier.
    pub fn confirm(
        &mut self,
        challenge: &[u8; 32],
        mac: &[u8; 32],
        now_ns: u64,
    ) -> Result<HolderVerifier> {
        let pending = self.pending.take().ok_or(Error::AuthFailed)?;
        if &pending.challenge != challenge {
            return Err(Error::AuthFailed);
        }
        if now_ns > pending.expires_at_ns {
            return Err(Error::AuthFailed);
        }
        if !constant_time_eq(&pending.expected_mac, mac) {
            return Err(Error::AuthFailed);
        }
        Ok(HolderVerifier::Mac(pending.holder_key))
    }
}
