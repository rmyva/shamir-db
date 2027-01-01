//! Durable audit records for authentication-key administration.

use serde::{Deserialize, Serialize};
use shamir_connect::common::error::{Error, Result};

use super::record::{decode_strict, AUTH_KEY_RECORD_VERSION};

/// Kind of credential-administration change recorded in the audit keyspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthKeyAuditAction {
    /// A key was enrolled.
    EnrollAuthKey,
    /// A key was revoked.
    RevokeAuthKey,
    /// Password login was disabled.
    DisablePasswordLogin,
    /// Password login was enabled.
    EnablePasswordLogin,
    /// Restore quarantine was established.
    QuarantineCredentials,
    /// Restore quarantine was released.
    ReleaseQuarantine,
    /// The password was changed and the active keys were kept.
    ChangePasswordKeptKeys,
    /// The password was changed and every active key was revoked.
    ChangePasswordRevokedKeys,
    /// A bootstrap-token session set the first password; keys kept.
    SetInitialPasswordKeptKeys,
    /// A bootstrap-token session set the first password; keys revoked.
    SetInitialPasswordRevokedKeys,
    /// The host's administrator gave a superuser a new one-time token.
    RecoverSuperuser,
}

/// Target account of one audit record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AuthKeyAuditTarget<'a> {
    /// Immutable target user id.
    pub user_id: [u8; 16],
    /// Target username.
    pub username: &'a str,
}

/// One credential-administration audit record (no key or proof bytes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthKeyAuditRecord {
    /// Persisted record format version.
    pub record_version: u32,
    /// Monotonic audit sequence number.
    pub seq: u64,
    /// Change timestamp (Unix nanoseconds).
    pub at_ns: u64,
    /// Actor identifier.
    pub actor: String,
    /// Action taken.
    pub action: AuthKeyAuditAction,
    /// Immutable target user id.
    pub target_user_id: [u8; 16],
    /// Target username.
    pub target_username: String,
    /// Affected key id, when the change concerns one key.
    pub kid: Option<String>,
    /// Affected key fingerprint, when the change concerns one key.
    pub fingerprint: Option<String>,
    /// Outcome marker.
    pub result: String,
    /// Revoked key ids, when an account-wide change revoked keys. Missing on
    /// pre-extension audit records for backward-compatible decoding.
    #[serde(default)]
    pub revoked_kids: Option<Vec<String>>,
    /// Count of keys an account-wide change revoked; `None` for other actions.
    pub revoked_keys: Option<u64>,
}

impl AuthKeyAuditRecord {
    /// Build a successful audit record; `credential` is `(kid, fingerprint)`.
    pub(crate) fn ok(
        seq: u64,
        at_ns: u64,
        actor: &str,
        action: AuthKeyAuditAction,
        target: AuthKeyAuditTarget<'_>,
        credential: Option<(&str, &str)>,
    ) -> Self {
        let (kid, fingerprint) = match credential {
            Some((kid, fingerprint)) => (Some(kid.to_string()), Some(fingerprint.to_string())),
            None => (None, None),
        };
        Self {
            record_version: AUTH_KEY_RECORD_VERSION,
            seq,
            at_ns,
            actor: actor.to_string(),
            action,
            target_user_id: target.user_id,
            target_username: target.username.to_string(),
            kid,
            fingerprint,
            result: "ok".to_string(),
            revoked_kids: None,
            revoked_keys: None,
        }
    }
}

pub(crate) fn encode_auth_key_audit(record: &AuthKeyAuditRecord) -> Result<Vec<u8>> {
    rmp_serde::to_vec_named(record).map_err(|e| Error::Encoding(format!("auth audit encode: {e}")))
}

pub(crate) fn decode_auth_key_audit(blob: &[u8]) -> Result<AuthKeyAuditRecord> {
    let record: AuthKeyAuditRecord = decode_strict(blob, "auth audit")?;
    if record.record_version != AUTH_KEY_RECORD_VERSION {
        return Err(Error::Encoding(
            "auth audit record: unsupported record version".to_string(),
        ));
    }
    Ok(record)
}
