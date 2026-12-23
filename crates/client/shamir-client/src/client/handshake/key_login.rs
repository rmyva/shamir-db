use std::fmt::{self, Write as _};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncWrite};
use zeroize::Zeroizing;

use shamir_connect::client::key_login::KeyLoginClient;
use shamir_connect::common::credential::{CredentialAlgorithm, HolderSigner, UserPublicKey};
use shamir_connect::common::crypto::{
    ed25519_verify_strict, sha256, try_random_array, Ed25519Keypair,
};
use shamir_connect::common::error::EnvironmentError;
use shamir_connect::common::key_login::{
    build_key_login_receipt_transcript, verify_key_login_receipt, KeyLoginHello,
};
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_connect::frames::key_login::{
    KeyLoginChallengeFrame, KeyLoginGrantFrame, KeyLoginHelloFrame, KeyLoginProofsFrame,
};
use shamir_connect::frames::session::{listener_profile_name, SESSION_AUDIENCE};

use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};

use super::wire::login_reply_error;
use crate::client::transport::ChannelBinding;
use crate::error::{ClientError, IdentityFailure, PendingRotation};

pub(crate) const PHASE_KEY_LOGIN: u8 = 5;

fn mark_phase(phase: Option<&AtomicU8>, value: u8) {
    if let Some(phase) = phase {
        phase.store(value, Ordering::Relaxed);
    }
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_hex_64(text: &str) -> Option<[u8; 32]> {
    let trimmed = text.trim_matches(|c: char| c.is_ascii_whitespace());
    let bytes = trimmed.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, pair) in bytes.chunks_exact(2).enumerate() {
        out[i] = (hex_digit(pair[0])? << 4) | hex_digit(pair[1])?;
    }
    Some(out)
}

/// Why a [`CredentialSigner`] did not sign.
pub type SignerError = Box<dyn std::error::Error + Send + Sync>;

/// A signature of a [`CredentialSigner`] in flight.
pub type SignFuture<'a> = Pin<Box<dyn Future<Output = Result<[u8; 64], SignerError>> + Send + 'a>>;

/// A credential key the caller holds: an HSM, an agent, a key service.
///
/// The library checks every signature against [`Self::public_key`] before it
/// sends it. A login drops the future when its `handshake_timeout` elapses, so
/// `sign` must not block its thread.
pub trait CredentialSigner: Send + Sync {
    /// The Ed25519 public key of the signing key; read once.
    fn public_key(&self) -> [u8; 32];

    /// The Ed25519 signature of `message`, exactly as given.
    fn sign<'a>(&'a self, message: &'a [u8]) -> SignFuture<'a>;
}

#[derive(Clone)]
enum KeySource {
    Seed(Ed25519Keypair),
    Signer {
        public_key: [u8; 32],
        signer: Arc<dyn CredentialSigner>,
    },
}

/// User credential signing key (secret bytes redacted in `Debug`).
#[derive(Clone)]
pub struct CredentialKey {
    inner: KeySource,
}

impl fmt::Debug for CredentialKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CredentialKey(<REDACTED>)")
    }
}

impl CredentialKey {
    /// Build from a 32-byte seed.
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self {
            inner: KeySource::Seed(Ed25519Keypair::from_seed(&seed)),
        }
    }

    /// Build from exactly 64 ASCII hex digits (leading/trailing ASCII
    /// whitespace allowed).
    pub fn from_hex(text: &str) -> Result<Self, ClientError> {
        let seed = parse_hex_64(text)
            .map(Zeroizing::new)
            .ok_or(ClientError::InvalidCredential("expected 64 hex digits"))?;
        Ok(Self {
            inner: KeySource::Seed(Ed25519Keypair::from_seed(&seed)),
        })
    }

    /// Use a key the caller holds; every login signs through `signer`.
    pub fn from_signer(signer: Arc<dyn CredentialSigner>) -> Self {
        Self {
            inner: KeySource::Signer {
                public_key: signer.public_key(),
                signer,
            },
        }
    }

    /// Public key of this credential.
    pub fn public_key(&self) -> UserPublicKey {
        UserPublicKey::from_bytes(match &self.inner {
            KeySource::Seed(keypair) => keypair.public_bytes(),
            KeySource::Signer { public_key, .. } => *public_key,
        })
    }

    /// Domain-separated fingerprint of the public key.
    pub fn fingerprint(&self) -> [u8; 32] {
        self.public_key().fingerprint()
    }

    /// Lowercase hex fingerprint (64 chars).
    pub fn fingerprint_hex(&self) -> String {
        let fingerprint = self.fingerprint();
        let mut out = String::with_capacity(64);
        for byte in fingerprint {
            let _ = write!(&mut out, "{byte:02x}");
        }
        out
    }

    /// Sign a message with the credential key. A signer's answer that does not
    /// verify against its public key is refused.
    pub async fn sign(&self, message: &[u8]) -> Result<[u8; 64], ClientError> {
        match &self.inner {
            KeySource::Seed(keypair) => Ok(keypair.sign(message)),
            KeySource::Signer { public_key, signer } => {
                let signature = signer
                    .sign(message)
                    .await
                    .map_err(ClientError::CredentialSigner)?;
                if !ed25519_verify_strict(public_key, message, &signature) {
                    return Err(ClientError::InvalidCredential(
                        "the signature does not verify against the signer's public key",
                    ));
                }
                Ok(signature)
            }
        }
    }
}

pub(crate) struct KeyLoginRequest<'a> {
    pub(crate) username: String,
    pub(crate) kid: String,
    pub(crate) credential: &'a CredentialKey,
    pub(crate) binding: ChannelBinding,
    pub(crate) trusted_pin: [u8; 32],
    pub(crate) canonical_authority: String,
    pub(crate) origin: Option<String>,
    pub(crate) phase: Option<&'a AtomicU8>,
}

pub(crate) struct KeyLoginOutcome {
    pub(crate) grant: shamir_connect::frames::session::SessionGrant,
    pub(crate) holder: HolderSigner,
    pub(crate) pinned_hash: [u8; 32],
    pub(crate) server_identity_version: u64,
}

pub(crate) fn fresh_client_nonce() -> Result<[u8; 32], ClientError> {
    let entropy = |e: EnvironmentError| {
        ClientError::handshake_with(
            "client nonce generation",
            shamir_connect::Error::Environment(e),
        )
    };
    let mut nonce: [u8; 32] = try_random_array().map_err(entropy)?;
    if nonce.iter().all(|&b| b == 0) {
        nonce = try_random_array().map_err(entropy)?;
    }
    if nonce.iter().all(|&b| b == 0) {
        return Err(entropy(EnvironmentError::Entropy));
    }
    Ok(nonce)
}

pub(crate) async fn run_key_login<R, W>(
    r: &mut R,
    w: &mut W,
    req: KeyLoginRequest<'_>,
) -> Result<KeyLoginOutcome, ClientError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    mark_phase(req.phase, PHASE_KEY_LOGIN);

    let client_nonce = fresh_client_nonce()?;

    let session_keypair = Ed25519Keypair::try_generate().map_err(|e| {
        ClientError::handshake_with(
            "session signing keypair generation",
            shamir_connect::Error::Environment(e),
        )
    })?;

    let hello = KeyLoginHello {
        username: req.username.clone(),
        kid: req.kid.clone(),
        algorithm: CredentialAlgorithm::Ed25519,
        client_nonce,
        audience: SESSION_AUDIENCE.to_owned(),
        session_signing_key: UserPublicKey::from_bytes(session_keypair.public_bytes()),
    };

    let profile = SessionBindingProfile::new(
        listener_profile_name(req.binding.transport).to_owned(),
        req.binding.transport,
        req.binding.mode,
        req.binding.exporter,
    );

    let hello_bytes = KeyLoginHelloFrame::from_hello(&hello, &req.canonical_authority)
        .encode()
        .map_err(|e| ClientError::Protocol(format!("key login hello encode: {e}")))?;
    write_frame(&mut *w, &hello_bytes)
        .await
        .map_err(|e| ClientError::transport("send key login hello", e))?;

    let challenge_bytes = read_frame(&mut *r, MAX_PRE_AUTH_FRAME)
        .await
        .map_err(|e| login_reply_error("read key login challenge", "before the challenge", e))?;
    let challenge_frame = KeyLoginChallengeFrame::decode(&challenge_bytes)
        .map_err(|e| ClientError::handshake_with(e.to_string(), e))?;

    let client_pinned_to = |pin: [u8; 32]| {
        KeyLoginClient::new(
            hello.clone(),
            req.canonical_authority.clone(),
            req.origin.clone(),
            profile.clone(),
            challenge_frame.connection_nonce,
            pin,
        )
    };
    let client = client_pinned_to(req.trusted_pin);

    let now_ns = UnixNanos::try_now()
        .map_err(|e| {
            ClientError::handshake_with("clock unavailable", shamir_connect::Error::Environment(e))
        })?
        .as_u64();

    let verified = client
        .verify_challenge(&challenge_frame.challenge, now_ns)
        .map_err(|e| {
            let presented = sha256(&challenge_frame.challenge.server_identity_key);
            // Pinned to the presented key, only the signature can still fail.
            let unsigned = matches!(
                client_pinned_to(presented).verify_challenge(&challenge_frame.challenge, now_ns),
                Err(shamir_connect::Error::ServerIdentityChanged)
            );
            let reason = if unsigned {
                IdentityFailure::IdentitySigInvalid
            } else {
                IdentityFailure::PinMismatch
            };
            ClientError::handshake_with(e.to_string(), e)
                .presenting(presented)
                .failed_as(reason)
        })?;

    // Another key passes `verify_challenge` only over a signed rotation chain.
    // As with password login it is not taken silently: the caller decides, and
    // nothing has been signed yet.
    let pinned_hash = sha256(&verified.server_identity_key);
    if pinned_hash != req.trusted_pin {
        if let Some(rotation) = challenge_frame.challenge.challenge_rotation.as_ref() {
            return Err(ClientError::rotation_pending(PendingRotation {
                previous_pin: req.trusted_pin,
                new_pin: pinned_hash,
                transition_until_ns: rotation.transition_until_ns,
            }));
        }
        return Err(ClientError::handshake_with(
            "key login server identity changed",
            shamir_connect::Error::ServerIdentityChanged,
        )
        .presenting(pinned_hash));
    }

    let signature = req
        .credential
        .sign(&client.credential_proof_input(&verified))
        .await?;
    let proofs = client
        .assemble_proofs(&verified, signature, &session_keypair)
        .map_err(|e| ClientError::handshake_with(e.to_string(), e))?;

    let proofs_frame = KeyLoginProofsFrame {
        challenge_id: challenge_frame.challenge.challenge_id,
        proofs,
    };
    let proofs_bytes = proofs_frame
        .encode()
        .map_err(|e| ClientError::Protocol(format!("key login proofs encode: {e}")))?;
    write_frame(&mut *w, &proofs_bytes)
        .await
        .map_err(|e| ClientError::transport("send key login proofs", e))?;

    let grant_bytes = read_frame(&mut *r, MAX_FRAME_SIZE_DEFAULT)
        .await
        .map_err(|e| login_reply_error("read key login grant", "after the proof", e))?;
    let grant = KeyLoginGrantFrame::decode(&grant_bytes)
        .map_err(|e| ClientError::handshake_with(e.to_string(), e))?;

    if grant.server_identity_key != verified.server_identity_key
        || grant.challenge_transcript_hash != verified.challenge_transcript_hash
        || grant.username != hello.username
        || grant.kid != hello.kid
        || grant.audience != hello.audience
        || grant.session_signing_key != hello.session_signing_key
        || grant.server_identity_version != challenge_frame.challenge.server_identity_version
    {
        return Err(ClientError::handshake_with(
            "key login grant mismatch",
            shamir_connect::Error::ServerSignatureInvalid,
        ));
    }

    let receipt_transcript = build_key_login_receipt_transcript(
        &grant.challenge_transcript_hash,
        &grant.session.handle,
        &grant.session.internal_identity,
        grant.session.generation.as_u64(),
        grant.session.generation_nonce.as_bytes(),
    );
    if !verify_key_login_receipt(
        &grant.server_identity_key,
        &receipt_transcript,
        &grant.receipt_sig,
    ) {
        return Err(ClientError::handshake_with(
            "key login receipt invalid",
            shamir_connect::Error::ServerSignatureInvalid,
        ));
    }

    let outcome = KeyLoginOutcome {
        server_identity_version: grant.server_identity_version,
        grant: grant.session,
        holder: HolderSigner::Ed25519(session_keypair),
        pinned_hash,
    };
    Ok(outcome)
}
