//! Server-side key-login challenge and proof verification state machine.

use crate::common::credential::{verify_user_signature, HolderProof, UserPublicKey, UserSignature};
use crate::common::crypto::{sha256, try_random_array, Ed25519Keypair};
use crate::common::error::{Error, Result};
use crate::common::handle::{SessionHandle, SessionIdentity};
use crate::common::key_login::{
    build_key_login_challenge_transcript, build_key_login_credential_proof_transcript,
    build_key_login_hello_transcript, build_key_login_receipt_transcript,
    build_key_login_session_key_transcript, KeyLoginChallenge, KeyLoginContext, KeyLoginGrant,
    KeyLoginHello, KEY_LOGIN_CHALLENGE_ID_BYTES, KEY_LOGIN_CHALLENGE_TTL_NS,
};

struct PendingKeyLogin {
    connection_nonce: [u8; 32],
    challenge_id: [u8; KEY_LOGIN_CHALLENGE_ID_BYTES],
    challenge_transcript: Vec<u8>,
    hello: KeyLoginHello,
    expires_at_ns: u64,
    server_identity_key: [u8; 32],
    server_identity_version: u64,
}

/// Single in-flight server state for key-based login.
pub struct KeyLoginServer {
    pending: Option<PendingKeyLogin>,
}

impl core::fmt::Debug for KeyLoginServer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("KeyLoginServer")
            .field("pending", &"<REDACTED>")
            .finish()
    }
}

impl Default for KeyLoginServer {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyLoginServer {
    /// Create an idle server key-login state machine.
    pub fn new() -> Self {
        Self { pending: None }
    }

    /// Whether a pending challenge is stored.
    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Begin a key-login attempt and issue a signed challenge.
    ///
    /// A second `begin` invalidates any prior pending challenge.
    pub fn begin(
        &mut self,
        hello: KeyLoginHello,
        context: &KeyLoginContext,
        identity: &Ed25519Keypair,
        now_ns: u64,
    ) -> Result<KeyLoginChallenge> {
        if context.server_identity_key != identity.public_bytes() {
            return Err(Error::InvalidInput("server identity key mismatch"));
        }
        if hello.client_nonce.iter().all(|&b| b == 0) {
            return Err(Error::InvalidInput("client nonce all zero"));
        }

        let mut server_nonce = [0u8; 32];
        let mut have_nonce = false;
        for _ in 0..2 {
            let candidate = try_random_array::<32>()?;
            if candidate.iter().any(|&b| b != 0) {
                server_nonce = candidate;
                have_nonce = true;
                break;
            }
        }
        if !have_nonce {
            return Err(Error::InvalidInput("all-zero server nonce"));
        }

        let challenge_id = try_random_array::<{ KEY_LOGIN_CHALLENGE_ID_BYTES }>()?;
        let expires_at_ns = now_ns.saturating_add(KEY_LOGIN_CHALLENGE_TTL_NS);

        let hello_transcript = build_key_login_hello_transcript(&hello, context);
        let challenge_transcript = build_key_login_challenge_transcript(
            &hello_transcript,
            &server_nonce,
            &challenge_id,
            expires_at_ns,
        );
        let challenge_sig = identity.sign(&challenge_transcript);

        self.pending = Some(PendingKeyLogin {
            connection_nonce: context.connection_nonce,
            challenge_id,
            challenge_transcript,
            hello: hello.clone(),
            expires_at_ns,
            server_identity_key: context.server_identity_key,
            server_identity_version: context.server_identity_version,
        });

        Ok(KeyLoginChallenge {
            server_nonce,
            challenge_id,
            expires_at_ns,
            server_identity_key: context.server_identity_key,
            server_identity_version: context.server_identity_version,
            challenge_rotation: None,
            challenge_sig,
        })
    }

    /// Verify the client's key-login proofs against the pending challenge.
    ///
    /// The pending challenge is consumed on every call after `begin`, even
    /// when verification fails (single-use / replay resistant).
    pub fn verify(
        &mut self,
        challenge_id: &[u8; KEY_LOGIN_CHALLENGE_ID_BYTES],
        connection_nonce: &[u8; 32],
        credential_public_key: &UserPublicKey,
        credential_proof: &UserSignature,
        session_key_proof: &HolderProof,
        now_ns: u64,
    ) -> Result<KeyLoginGrant> {
        let pending = self.pending.take().ok_or(Error::AuthFailed)?;
        if &pending.challenge_id != challenge_id {
            return Err(Error::AuthFailed);
        }
        if &pending.connection_nonce != connection_nonce {
            return Err(Error::AuthFailed);
        }
        if now_ns > pending.expires_at_ns {
            return Err(Error::AuthFailed);
        }

        let credential_transcript =
            build_key_login_credential_proof_transcript(&pending.challenge_transcript);
        let session_transcript =
            build_key_login_session_key_transcript(&pending.challenge_transcript);

        let credential_ok = verify_user_signature(
            credential_public_key,
            &credential_transcript,
            credential_proof,
        );
        let session_sig = match session_key_proof {
            HolderProof::Ed25519(signature) => UserSignature::from_bytes(*signature),
            HolderProof::Mac(_) => UserSignature::from_bytes([0u8; 64]),
        };
        let session_verified = verify_user_signature(
            &pending.hello.session_signing_key,
            &session_transcript,
            &session_sig,
        );
        let session_ok = matches!(session_key_proof, HolderProof::Ed25519(_)) && session_verified;
        if !(credential_ok && session_ok) {
            return Err(Error::AuthFailed);
        }

        Ok(KeyLoginGrant {
            username: pending.hello.username,
            kid: pending.hello.kid,
            session_signing_key: pending.hello.session_signing_key,
            audience: pending.hello.audience,
            server_identity_key: pending.server_identity_key,
            server_identity_version: pending.server_identity_version,
            challenge_transcript_hash: sha256(&pending.challenge_transcript),
        })
    }
}

/// Sign a key-login receipt transcript with the server identity key.
pub fn sign_key_login_receipt(
    identity: &Ed25519Keypair,
    grant: &KeyLoginGrant,
    handle: &SessionHandle,
    internal_identity: &SessionIdentity,
    generation: u64,
    generation_nonce: &[u8; 32],
) -> [u8; 64] {
    let transcript = build_key_login_receipt_transcript(
        &grant.challenge_transcript_hash,
        handle,
        internal_identity,
        generation,
        generation_nonce,
    );
    identity.sign(&transcript)
}
