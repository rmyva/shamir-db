//! Credential algorithms, user keys, signatures, and holder proofs.
//!
//! Both password-derived MAC keys (SCRAM `client_key`) and ephemeral
//! Ed25519 session-signing keys use the same [`HolderProof`] /
//! [`HolderSigner`] / [`HolderVerifier`] surface.

use zeroize::Zeroizing;

use crate::common::crypto::{
    constant_time_eq, ed25519_verify_strict, hmac_sha256, sha256, Ed25519Keypair,
};
use crate::common::domain_tags::{AUTH_KEY_ENROLL_V1, AUTH_KEY_FINGERPRINT_V1};
use crate::common::error::{Error, Result};

use super::transcript::Transcript;

/// User credential algorithm identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CredentialAlgorithm {
    /// Ed25519 user key.
    Ed25519 = 1,
}

impl CredentialAlgorithm {
    /// Wire byte.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Parse from wire byte (fail-closed on unknown values).
    pub fn from_u8(byte: u8) -> Result<Self> {
        match byte {
            1 => Ok(Self::Ed25519),
            _ => Err(Error::InvalidInput("unknown credential algorithm")),
        }
    }
}

/// Public user key (Ed25519 verifying key bytes).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct UserPublicKey([u8; 32]);

impl core::fmt::Debug for UserPublicKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let fingerprint = self.fingerprint();
        write!(
            f,
            "UserPublicKey({:02x}{:02x}{:02x}{:02x})",
            fingerprint[0], fingerprint[1], fingerprint[2], fingerprint[3]
        )
    }
}

impl UserPublicKey {
    /// Wrap raw public key bytes.
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Raw public key bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Domain-separated key fingerprint (`SHA256(tag || public_key)`).
    pub fn fingerprint(&self) -> [u8; 32] {
        let mut input = Vec::with_capacity(AUTH_KEY_FINGERPRINT_V1.len() + 32);
        input.extend_from_slice(AUTH_KEY_FINGERPRINT_V1);
        input.extend_from_slice(&self.0);
        sha256(&input)
    }
}

/// 64-byte Ed25519 user signature (redacted in `Debug`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct UserSignature([u8; 64]);

impl core::fmt::Debug for UserSignature {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("UserSignature(<REDACTED:64>)")
    }
}

impl UserSignature {
    /// Wrap raw signature bytes.
    pub const fn from_bytes(bytes: [u8; 64]) -> Self {
        Self(bytes)
    }

    /// Raw signature bytes.
    pub const fn as_bytes(&self) -> &[u8; 64] {
        &self.0
    }
}

/// Verify a user's strict Ed25519 signature over `message`.
pub fn verify_user_signature(
    public_key: &UserPublicKey,
    message: &[u8],
    signature: &UserSignature,
) -> bool {
    ed25519_verify_strict(&public_key.0, message, &signature.0)
}

/// Bytes a new user key signs to prove possession at enrollment.
///
/// Layout: tag `AUTH_KEY_ENROLL_V1`, then `bytes(server_identity_pin)`
/// (SHA-256 of the server identity key of the signer's session),
/// `bytes(account)`, `bytes(public_key_fingerprint)`, `bytes(challenge_id)`,
/// `bytes(nonce)`, `u64(expires_at_ns)`.
pub fn build_auth_key_enrollment_transcript(
    server_identity_pin: &[u8; 32],
    account: &str,
    public_key: &UserPublicKey,
    challenge_id: &str,
    nonce: &[u8; 32],
    expires_at_ns: u64,
) -> Vec<u8> {
    let mut t = Transcript::new(AUTH_KEY_ENROLL_V1);
    t.bytes(server_identity_pin)
        .bytes(account.as_bytes())
        .bytes(&public_key.fingerprint())
        .bytes(challenge_id.as_bytes())
        .bytes(nonce)
        .u64(expires_at_ns);
    t.finish()
}

/// Kind of holder proof (matches the credential algorithm used to sign).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum HolderKind {
    /// Ed25519 signature (64 bytes).
    Ed25519 = 1,
    /// HMAC-SHA256 tag (32 bytes).
    Mac = 2,
}

impl HolderKind {
    /// Wire byte.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Parse from wire byte (fail-closed on unknown values).
    pub fn from_u8(byte: u8) -> Result<Self> {
        match byte {
            1 => Ok(Self::Ed25519),
            2 => Ok(Self::Mac),
            _ => Err(Error::InvalidInput("unknown holder kind")),
        }
    }
}

/// Proof that the holder controls the session key (redacted in `Debug`).
#[derive(Clone, PartialEq, Eq)]
pub enum HolderProof {
    /// Ed25519 signature bytes.
    Ed25519([u8; 64]),
    /// HMAC-SHA256 tag bytes.
    Mac([u8; 32]),
}

impl core::fmt::Debug for HolderProof {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("HolderProof(<REDACTED>)")
    }
}

impl HolderProof {
    /// Proof kind.
    pub const fn kind(&self) -> HolderKind {
        match self {
            Self::Ed25519(_) => HolderKind::Ed25519,
            Self::Mac(_) => HolderKind::Mac,
        }
    }

    /// Raw proof bytes.
    pub fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Ed25519(bytes) => &bytes[..],
            Self::Mac(bytes) => &bytes[..],
        }
    }

    /// Construct from a kind and exact-length proof bytes.
    pub fn from_bytes(kind: HolderKind, bytes: &[u8]) -> Result<Self> {
        let invalid = || Error::InvalidInput("invalid holder proof");
        match kind {
            HolderKind::Ed25519 => {
                let exact: [u8; 64] = bytes.try_into().map_err(|_| invalid())?;
                Ok(Self::Ed25519(exact))
            }
            HolderKind::Mac => {
                let exact: [u8; 32] = bytes.try_into().map_err(|_| invalid())?;
                Ok(Self::Mac(exact))
            }
        }
    }

    /// Encode as `kind byte || proof bytes`.
    pub fn encode(&self) -> Vec<u8> {
        let proof = self.as_bytes();
        let mut out = Vec::with_capacity(1 + proof.len());
        out.push(self.kind().as_u8());
        out.extend_from_slice(proof);
        out
    }

    /// Decode `kind byte || proof bytes`, rejecting trailing/unknown data.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let (first, rest) = bytes
            .split_first()
            .ok_or(Error::InvalidInput("invalid holder proof"))?;
        let kind = HolderKind::from_u8(*first)?;
        Self::from_bytes(kind, rest)
    }
}

/// Holder-side signer (redacted in `Debug`).
pub enum HolderSigner {
    /// Ed25519 signing keypair.
    Ed25519(Ed25519Keypair),
    /// Symmetric HMAC key.
    Mac(Zeroizing<[u8; 32]>),
}

impl core::fmt::Debug for HolderSigner {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("HolderSigner(<REDACTED>)")
    }
}

impl HolderSigner {
    /// Signer kind.
    pub const fn kind(&self) -> HolderKind {
        match self {
            Self::Ed25519(_) => HolderKind::Ed25519,
            Self::Mac(_) => HolderKind::Mac,
        }
    }

    /// Prove possession of the holder key over `transcript`.
    pub fn prove(&self, transcript: &[u8]) -> HolderProof {
        match self {
            Self::Ed25519(keypair) => HolderProof::Ed25519(keypair.sign(transcript)),
            Self::Mac(key) => HolderProof::Mac(hmac_sha256(&key[..], transcript)),
        }
    }

    /// Build the matching verifier without exposing private key material.
    pub fn verifying(&self) -> HolderVerifier {
        match self {
            Self::Ed25519(keypair) => {
                HolderVerifier::Ed25519(UserPublicKey::from_bytes(keypair.public_bytes()))
            }
            Self::Mac(key) => HolderVerifier::Mac(key.clone()),
        }
    }
}

/// Verifier-side holder key (redacted in `Debug`).
#[derive(Clone)]
pub enum HolderVerifier {
    /// Ed25519 public key.
    Ed25519(UserPublicKey),
    /// Symmetric HMAC key.
    Mac(Zeroizing<[u8; 32]>),
}

impl core::fmt::Debug for HolderVerifier {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("HolderVerifier(<REDACTED>)")
    }
}

impl HolderVerifier {
    /// Verifier kind.
    pub const fn kind(&self) -> HolderKind {
        match self {
            Self::Ed25519(_) => HolderKind::Ed25519,
            Self::Mac(_) => HolderKind::Mac,
        }
    }

    /// Verify a holder proof over `transcript`.
    ///
    /// A proof whose kind differs from this verifier's kind is rejected.
    pub fn verify(&self, transcript: &[u8], proof: &HolderProof) -> bool {
        if proof.kind() != self.kind() {
            return false;
        }
        match (self, proof) {
            (Self::Ed25519(public_key), HolderProof::Ed25519(signature)) => {
                verify_user_signature(public_key, transcript, &UserSignature(*signature))
            }
            (Self::Mac(key), HolderProof::Mac(tag)) => {
                let expected = hmac_sha256(&key[..], transcript);
                constant_time_eq(&expected, tag)
            }
            _ => false,
        }
    }
}
