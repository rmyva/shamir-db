//! Client-side key-based login challenge verification and proof generation.

use crate::common::credential::{HolderProof, UserSignature};
use crate::common::crypto::{constant_time_eq, ed25519_verify_strict, sha256, Ed25519Keypair};
use crate::common::error::{Error, Result};
use crate::common::key_login::{
    build_key_login_challenge_transcript, build_key_login_credential_proof_transcript,
    build_key_login_hello_transcript, build_key_login_session_key_transcript, KeyLoginChallenge,
    KeyLoginClientProofs, KeyLoginContext, KeyLoginHello,
};
use crate::common::rotation::build_rotation_proof_input;
use crate::common::transcript::SessionBindingProfile;

use super::rotation::verify_rotation_window;

/// Client-side key-login state bound to pinned server identity and binding.
#[derive(Clone)]
pub struct KeyLoginClient {
    hello: KeyLoginHello,
    expected_authority: String,
    origin: Option<String>,
    binding: SessionBindingProfile,
    connection_nonce: [u8; 32],
    pin_hash: [u8; 32],
}

impl core::fmt::Debug for KeyLoginClient {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("KeyLoginClient")
            .field("hello", &self.hello)
            .field("expected_authority", &self.expected_authority)
            .field("origin", &self.origin)
            .field("binding", &self.binding)
            .field("connection_nonce", &"<REDACTED>")
            .field("pin_hash", &"<REDACTED>")
            .finish()
    }
}

/// Verified key-login challenge material ready for proof signing.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct VerifiedKeyLoginChallenge {
    /// Verified server identity public key.
    pub server_identity_key: [u8; 32],
    /// Exact client hello transcript bytes.
    pub hello_transcript: Vec<u8>,
    /// Exact challenge transcript bytes.
    pub challenge_transcript: Vec<u8>,
    /// SHA-256 of `challenge_transcript`.
    pub challenge_transcript_hash: [u8; 32],
}

impl KeyLoginClient {
    /// Create a client key-login context.
    pub fn new(
        hello: KeyLoginHello,
        expected_authority: String,
        origin: Option<String>,
        binding: SessionBindingProfile,
        connection_nonce: [u8; 32],
        pin_hash: [u8; 32],
    ) -> Self {
        Self {
            hello,
            expected_authority,
            origin,
            binding,
            connection_nonce,
            pin_hash,
        }
    }

    /// The client's hello payload.
    pub fn hello(&self) -> &KeyLoginHello {
        &self.hello
    }

    /// Verify the server identity, pin/rotation chain, and challenge expiry.
    ///
    /// The identity signature is checked first; failure returns
    /// [`Error::ServerIdentityChanged`]. An expired challenge returns
    /// [`Error::AuthFailed`]. The pin/rotation check runs before any proof
    /// can be produced.
    pub fn verify_challenge(
        &self,
        challenge: &KeyLoginChallenge,
        now_ns: u64,
    ) -> Result<VerifiedKeyLoginChallenge> {
        let context = KeyLoginContext {
            server_identity_key: challenge.server_identity_key,
            server_identity_version: challenge.server_identity_version,
            connection_nonce: self.connection_nonce,
            canonical_authority: self.expected_authority.clone(),
            origin: self.origin.clone(),
            binding: self.binding.clone(),
        };
        let hello_transcript = build_key_login_hello_transcript(&self.hello, &context);
        let challenge_transcript = build_key_login_challenge_transcript(
            &hello_transcript,
            &challenge.server_nonce,
            &challenge.challenge_id,
            challenge.expires_at_ns,
        );
        if !ed25519_verify_strict(
            &challenge.server_identity_key,
            &challenge_transcript,
            &challenge.challenge_sig,
        ) {
            return Err(Error::ServerIdentityChanged);
        }
        if now_ns > challenge.expires_at_ns {
            return Err(Error::AuthFailed);
        }

        let key_hash = sha256(&challenge.server_identity_key);
        if !constant_time_eq(&self.pin_hash, &key_hash) {
            let chain = challenge
                .challenge_rotation
                .as_ref()
                .ok_or(Error::ServerIdentityChanged)?;
            if !constant_time_eq(&self.pin_hash, &sha256(&chain.previous_pub)) {
                return Err(Error::ServerIdentityChanged);
            }
            let proof_input = build_rotation_proof_input(
                &chain.previous_pub,
                &challenge.server_identity_key,
                chain.transition_until_ns,
            );
            if !ed25519_verify_strict(&chain.previous_pub, &proof_input, &chain.rotation_proof) {
                return Err(Error::ServerIdentityChanged);
            }
            verify_rotation_window(chain.transition_until_ns, now_ns)?;
        }

        let challenge_transcript_hash = sha256(&challenge_transcript);
        Ok(VerifiedKeyLoginChallenge {
            server_identity_key: challenge.server_identity_key,
            hello_transcript,
            challenge_transcript,
            challenge_transcript_hash,
        })
    }

    /// Sign the credential and session-key proof transcripts for a verified challenge.
    pub fn sign_verified(
        &self,
        verified: &VerifiedKeyLoginChallenge,
        credential_key: &Ed25519Keypair,
        session_signing_key: &Ed25519Keypair,
    ) -> Result<KeyLoginClientProofs> {
        if &session_signing_key.public_bytes() != self.hello.session_signing_key.as_bytes() {
            return Err(Error::InvalidInput("session signing key mismatch"));
        }
        let signature = credential_key.sign(&self.credential_proof_input(verified));
        self.assemble_proofs(verified, signature, session_signing_key)
    }

    /// The bytes the credential key signs for a verified challenge.
    pub fn credential_proof_input(&self, verified: &VerifiedKeyLoginChallenge) -> Vec<u8> {
        build_key_login_credential_proof_transcript(&verified.challenge_transcript)
    }

    /// Client proofs from a `credential_signature` made over
    /// [`Self::credential_proof_input`], by a key the caller holds.
    pub fn assemble_proofs(
        &self,
        verified: &VerifiedKeyLoginChallenge,
        credential_signature: [u8; 64],
        session_signing_key: &Ed25519Keypair,
    ) -> Result<KeyLoginClientProofs> {
        if &session_signing_key.public_bytes() != self.hello.session_signing_key.as_bytes() {
            return Err(Error::InvalidInput("session signing key mismatch"));
        }
        let session_transcript =
            build_key_login_session_key_transcript(&verified.challenge_transcript);
        let credential_proof = UserSignature::from_bytes(credential_signature);
        let session_key_proof = HolderProof::Ed25519(session_signing_key.sign(&session_transcript));
        Ok(KeyLoginClientProofs {
            credential_proof,
            session_key_proof,
            server_identity_key: verified.server_identity_key,
            challenge_transcript_hash: verified.challenge_transcript_hash,
        })
    }

    /// Verify a challenge and produce the client key-login proofs.
    ///
    /// Verification (including pin/rotation checks) runs before any proof
    /// is produced.
    pub fn accept_challenge(
        &self,
        challenge: &KeyLoginChallenge,
        credential_key: &Ed25519Keypair,
        session_signing_key: &Ed25519Keypair,
        now_ns: u64,
    ) -> Result<KeyLoginClientProofs> {
        let verified = self.verify_challenge(challenge, now_ns)?;
        self.sign_verified(&verified, credential_key, session_signing_key)
    }
}
