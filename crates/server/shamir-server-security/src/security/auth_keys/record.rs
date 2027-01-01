//! Persisted record shape for authentication keys and credential metadata.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use shamir_connect::common::credential::UserPublicKey;
use shamir_connect::common::error::{Error, Result};
use shamir_query_types::auth::auth_key::{AuthKeyAlgorithm, AuthKeyView};

/// Keyspace for per-user authentication key records: key = user_id (16
/// bytes) followed by the UTF-8 key id, value = msgpack `AuthKeyRecord`.
/// These entries are separate from `users_v1`: the directory has no
/// application-level byte cap for the SCRAM user-record value, and the
/// key-count limits below are not user-record byte limits. A valid auth-key
/// value is at most 463 bytes in named MessagePack (64-byte kid, 32-byte
/// public key, 64-byte fingerprint, 128-byte label, version 1 and maximum-
/// width timestamps/epoch); including its 16-byte user id and up-to-64-byte
/// kid key, one stored entry is at most 543 bytes. Thus the ordinary 8 active
/// + 256 revoked records account for at most 143,352 bytes in this keyspace
/// after history trimming, excluding the separate append-only audit keyspace.
/// `encode_auth_key` only serializes: callers must enforce the constraints
/// behind this derived maximum.
pub(crate) const AUTH_KEYS_KEYSPACE: &str = "auth_keys_v1";
/// Keyspace for key-administration audit records: key = sequence number
/// (big-endian `u64`), value = msgpack `AuthKeyAuditRecord`.
pub(crate) const AUTH_KEY_AUDIT_KEYSPACE: &str = "auth_key_audit_v1";
/// Persisted authentication-key record version.
pub const AUTH_KEY_RECORD_VERSION: u32 = 1;
/// Maximum active (non-revoked) authentication keys per user.
pub const MAX_ACTIVE_AUTH_KEYS_PER_USER: usize = 8;
/// Maximum retained revoked-key history per user. This maintains ordinary
/// listing capacity for a 256-key history without trimming append-only audit.
pub const MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER: usize = 256;
/// Maximum UTF-8 byte length of an authentication-key label.
pub const MAX_AUTH_KEY_LABEL_BYTES: usize = 128;
/// Maximum UTF-8 byte length of an authentication-key identifier.
pub const MAX_AUTH_KEY_KID_BYTES: usize = 64;
/// Ed25519 public-key length in bytes.
pub const ED25519_PUBLIC_KEY_BYTES: usize = 32;
/// Hex fingerprint length in bytes (SHA-256 rendered lowercase hexadecimal).
pub const AUTH_KEY_FINGERPRINT_HEX_BYTES: usize = 64;

/// Maximum encoded size of an active `AuthKeyView` in the numeric MessagePack
/// wire format, at the limits above and with every `u64` at `u64::MAX`.
/// The eight numeric map keys are one byte each; strings use `str8`, the
/// public key uses `bin8`, option fields carry their present/absent marker,
/// and the algorithm tag is one byte. Encoded values are pinned by a real
/// numeric codec test alongside the response total below.
pub const MAX_ACTIVE_AUTH_KEY_VIEW_ENCODED_BYTES: usize = 1
    + 8
    + (2 + MAX_AUTH_KEY_KID_BYTES)
    + 1
    + (2 + ED25519_PUBLIC_KEY_BYTES)
    + (2 + AUTH_KEY_FINGERPRINT_HEX_BYTES)
    + (2 + MAX_AUTH_KEY_LABEL_BYTES)
    + 9
    + 1
    + 9;
/// Maximum encoded size of a revoked `AuthKeyView`, where the revocation
/// timestamp is a nine-byte `u64::MAX` representation, while active views
/// encode it as a one-byte nil marker.
pub const MAX_REVOKED_AUTH_KEY_VIEW_ENCODED_BYTES: usize =
    MAX_ACTIVE_AUTH_KEY_VIEW_ENCODED_BYTES + 8;
/// Maximum record count returned in one ordinary key listing: eight active
/// entries plus a 256-record revoked-history window.
pub const MAX_AUTH_KEY_LIST_ENTRIES_PER_USER: usize =
    MAX_ACTIVE_AUTH_KEYS_PER_USER + MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER;
/// Maximum encoded numeric MessagePack size of `DbResponse::AuthKeysListed`
/// for the ordinary key-count and per-field limits above. The array16 header
/// is three bytes because the 264-record count exceeds 255; the surrounding
/// maps and variant/field ids add four bytes.
pub const MAX_AUTH_KEY_LIST_ENCODED_BYTES: usize = 4
    + 3
    + MAX_ACTIVE_AUTH_KEYS_PER_USER * MAX_ACTIVE_AUTH_KEY_VIEW_ENCODED_BYTES
    + MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER * MAX_REVOKED_AUTH_KEY_VIEW_ENCODED_BYTES;
/// Maximum encoded transport response body: the application payload is nested
/// in the positional envelope as bin32, with a full-width optional request id.
pub const MAX_AUTH_KEY_LIST_RESPONSE_FRAME_BODY_BYTES: usize = MAX_AUTH_KEY_LIST_ENCODED_BYTES + 12;

const _: () = assert!(
    MAX_AUTH_KEY_LIST_RESPONSE_FRAME_BODY_BYTES <= shamir_transport_tcp::MAX_FRAME_SIZE_DEFAULT
);

/// One persisted authentication key. Public material only; `Debug` redacts
/// the raw public-key bytes.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthKeyRecord {
    /// Persisted record format version.
    pub record_version: u32,
    /// Server-assigned key identifier.
    pub kid: String,
    /// Signature algorithm.
    pub algorithm: AuthKeyAlgorithm,
    /// Raw public-key bytes.
    #[serde(with = "serde_bytes")]
    pub public_key: Vec<u8>,
    /// Domain-separated fingerprint (lowercase hex).
    pub fingerprint: String,
    /// Caller-supplied bounded label.
    pub label: String,
    /// Enrollment completion time (Unix nanoseconds).
    pub created_at_ns: u64,
    /// Last recorded successful key-login use (Unix nanoseconds).
    pub last_used_at_ns: Option<u64>,
    /// Revocation time (Unix nanoseconds), if revoked.
    pub revoked_at_ns: Option<u64>,
    /// Account credential epoch the key is bound to.
    pub credential_version: u64,
}

impl core::fmt::Debug for AuthKeyRecord {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AuthKeyRecord")
            .field("record_version", &self.record_version)
            .field("kid", &self.kid)
            .field("algorithm", &self.algorithm)
            .field("public_key", &"<REDACTED>")
            .field("fingerprint", &self.fingerprint)
            .field("label", &self.label)
            .field("created_at_ns", &self.created_at_ns)
            .field("last_used_at_ns", &self.last_used_at_ns)
            .field("revoked_at_ns", &self.revoked_at_ns)
            .field("credential_version", &self.credential_version)
            .finish()
    }
}

impl AuthKeyRecord {
    /// Whether the key is still active (not revoked).
    pub fn is_active(&self) -> bool {
        self.revoked_at_ns.is_none()
    }

    /// Read-only wire projection of this key.
    pub fn to_view(&self) -> AuthKeyView {
        AuthKeyView {
            kid: self.kid.clone(),
            algorithm: self.algorithm,
            public_key: self.public_key.clone(),
            fingerprint: self.fingerprint.clone(),
            label: self.label.clone(),
            created_at_ns: self.created_at_ns,
            revoked_at_ns: self.revoked_at_ns,
            credential_version: self.credential_version,
        }
    }

    fn validate_persisted(&self, expected_kid: &str) -> Result<()> {
        let invalid = |reason: &'static str| Error::Encoding(format!("auth key record: {reason}"));
        if self.record_version != AUTH_KEY_RECORD_VERSION {
            return Err(invalid("unsupported record version"));
        }
        if self.kid != expected_kid || !is_valid_kid(&self.kid) {
            return Err(invalid("key id mismatch"));
        }
        if self.public_key.len() != ED25519_PUBLIC_KEY_BYTES {
            return Err(invalid("invalid public key length"));
        }
        if self.label.len() > MAX_AUTH_KEY_LABEL_BYTES {
            return Err(invalid("label too long"));
        }
        let fingerprint = auth_key_fingerprint(self.algorithm, &self.public_key)
            .map_err(|_| invalid("invalid public key"))?;
        if self.fingerprint != fingerprint {
            return Err(invalid("fingerprint mismatch"));
        }
        Ok(())
    }
}

/// Compute the domain-separated fingerprint of a public key as lowercase hex.
pub fn auth_key_fingerprint(algorithm: AuthKeyAlgorithm, public_key: &[u8]) -> Result<String> {
    match algorithm {
        AuthKeyAlgorithm::Ed25519 => {
            let key: [u8; ED25519_PUBLIC_KEY_BYTES] = public_key
                .try_into()
                .map_err(|_| Error::InvalidInput("invalid Ed25519 public key length"))?;
            Ok(hex::encode(UserPublicKey::from_bytes(key).fingerprint()))
        }
    }
}

/// Credential metadata read from one user record. Missing fields on old
/// records decode to the pre-metadata behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthCredentialMetadata {
    /// Account credential epoch.
    pub credential_epoch: u64,
    /// Whether password (SCRAM) login is explicitly disabled.
    pub password_login_disabled: bool,
    /// Whether credentials are quarantined after a restore.
    pub credentials_quarantined: bool,
    /// Whether the account is an imported-disabled identity.
    pub imported_disabled: bool,
}

impl AuthCredentialMetadata {
    /// Whether password login may be attempted for this account.
    pub fn password_login_enabled(&self) -> bool {
        !self.imported_disabled && !self.password_login_disabled && !self.credentials_quarantined
    }

    /// Whether the account may authenticate at all.
    pub fn authentication_enabled(&self) -> bool {
        !self.imported_disabled && !self.credentials_quarantined
    }
}

/// What one enrollment stores and who asked for it.
#[derive(Clone, Copy)]
pub struct AuthKeyEnrollment<'a> {
    /// Account the key is enrolled for.
    pub username: &'a str,
    /// Signature algorithm.
    pub algorithm: AuthKeyAlgorithm,
    /// Raw public-key bytes.
    pub public_key: &'a [u8],
    /// Caller-supplied bounded label.
    pub label: &'a str,
    /// Audit actor.
    pub actor: &'a str,
}

/// Result of an enrollment call. `created == false` is an idempotent retry
/// that returned the already-active key with the same public key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthKeyEnrollmentOutcome {
    /// Stored key record.
    pub key: AuthKeyRecord,
    /// Whether this call created the key.
    pub created: bool,
}

/// Result of a revocation call. `revoked == false` is an idempotent retry
/// of an already-revoked key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthKeyRevocationOutcome {
    /// Stored key record.
    pub key: AuthKeyRecord,
    /// Whether this call revoked the key.
    pub revoked: bool,
}

pub(crate) fn is_valid_kid(kid: &str) -> bool {
    !kid.is_empty()
        && kid.len() <= MAX_AUTH_KEY_KID_BYTES
        && kid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn encode_auth_key_key(user_id: &[u8; 16], kid: &str) -> Vec<u8> {
    let mut key = Vec::with_capacity(16 + kid.len());
    key.extend_from_slice(user_id);
    key.extend_from_slice(kid.as_bytes());
    key
}

pub(crate) fn decode_strict<T: DeserializeOwned>(blob: &[u8], what: &str) -> Result<T> {
    let mut de = rmp_serde::Deserializer::new(std::io::Cursor::new(blob));
    let value: T = serde::Deserialize::deserialize(&mut de)
        .map_err(|e| Error::Encoding(format!("{what} decode: {e}")))?;
    if de.position() != blob.len() as u64 {
        return Err(Error::Encoding(format!("{what}: trailing bytes")));
    }
    Ok(value)
}

pub(crate) fn encode_auth_key(record: &AuthKeyRecord) -> Result<Vec<u8>> {
    rmp_serde::to_vec_named(record).map_err(|e| Error::Encoding(format!("auth key encode: {e}")))
}

pub(crate) fn decode_auth_key(kid: &str, blob: &[u8]) -> Result<AuthKeyRecord> {
    let record: AuthKeyRecord = decode_strict(blob, "auth key")?;
    record.validate_persisted(kid)?;
    Ok(record)
}
