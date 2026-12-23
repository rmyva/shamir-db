//! Key administration commands (`admin-shell.md` §9): `key list`, `key
//! enroll` and `key revoke` over the typed client methods (`list_auth_keys`,
//! `begin_auth_key_enrollment`, `add_auth_key`, `revoke_auth_key`). Every
//! peer string is sanitized through `output::sanitize`; the private key
//! never appears in output.

use std::fmt::Write as _;

use serde_json::{json, Value};
use shamir_client::{AuthKeyAlgorithm, AuthKeyView, CredentialKey};

use crate::shell::connect::SessionClient;
use crate::shell::output::{self, ShellError};

const MAX_USER_BYTES: usize = 64;

const MAX_KID_BYTES: usize = 64;

const MAX_LABEL_BYTES: usize = 128;

/// Key administration commands (`key list`, `key enroll`, `key revoke`).
#[derive(Debug, Clone)]
pub(in crate::shell) enum KeyCommand {
    /// `key list [--user USER]`
    List { user: Option<String> },
    /// `key enroll [--user USER] [--label LABEL] [--key-file PATH] [--yes]`
    Enroll {
        user: Option<String>,
        label: String,
        key_file: Option<String>,
        yes: bool,
    },
    /// `key revoke KID [--user USER] [--yes]`
    Revoke {
        kid: String,
        user: Option<String>,
        yes: bool,
    },
}

impl KeyCommand {
    /// Stable space-separated command id (JSON v1 `command` field, §5).
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            KeyCommand::List { .. } => "key list",
            KeyCommand::Enroll { .. } => "key enroll",
            KeyCommand::Revoke { .. } => "key revoke",
        }
    }

    /// Wire operation label (JSON v1 `op` field, §5).
    pub(in crate::shell) fn op(&self) -> &'static str {
        match self {
            KeyCommand::List { .. } => "ListAuthKeys",
            KeyCommand::Enroll { .. } => "AddAuthKey",
            KeyCommand::Revoke { .. } => "RevokeAuthKey",
        }
    }

    /// `key list` is read-only; enroll and revoke change server-side state.
    pub(in crate::shell) fn wants_confirm(&self) -> bool {
        !matches!(self, KeyCommand::List { .. })
    }

    /// An explicit `--yes` on the mutating commands.
    pub(in crate::shell) fn yes(&self) -> bool {
        match self {
            KeyCommand::List { .. } => false,
            KeyCommand::Enroll { yes, .. } | KeyCommand::Revoke { yes, .. } => *yes,
        }
    }

    /// Pre-connection validation: the optional `user`, the enrollment label,
    /// the key-file path and the revocation `kid` are checked HERE, before
    /// any dial or secret read. A malformed value is the fixed typed `Usage`
    /// refusal; nothing peer-supplied is echoed.
    pub(in crate::shell) fn validate(&self) -> Result<(), ShellError> {
        match self {
            KeyCommand::List { user } => match user {
                Some(user) if !valid_user(user) => Err(ShellError::Usage),
                _ => Ok(()),
            },
            KeyCommand::Enroll {
                user,
                label,
                key_file,
                ..
            } => {
                if let Some(user) = user {
                    if !valid_user(user) {
                        return Err(ShellError::Usage);
                    }
                }
                if !valid_label(label) {
                    return Err(ShellError::Usage);
                }
                if let Some(path) = key_file {
                    if path.is_empty() || path.len() > 4096 || path.chars().any(char::is_control) {
                        return Err(ShellError::Usage);
                    }
                }
                Ok(())
            }
            KeyCommand::Revoke { kid, user, .. } => {
                if !valid_kid(kid) {
                    return Err(ShellError::Usage);
                }
                match user {
                    Some(user) if !valid_user(user) => Err(ShellError::Usage),
                    _ => Ok(()),
                }
            }
        }
    }

    /// Execute the command; the enrollment credential enters separately and
    /// never appears in any projection.
    /// cancel-safe: NO — an enrollment may already be committed; do not
    /// retry on timeout.
    pub(in crate::shell) async fn execute(
        &self,
        client: &SessionClient,
        credential: Option<&CredentialKey>,
    ) -> Result<Value, ShellError> {
        match self {
            KeyCommand::List { user } => {
                let keys = client.list_auth_keys(user.as_deref()).await?;
                Ok(json!({
                    "keys": keys
                        .iter()
                        .map(key_record)
                        .collect::<Vec<Value>>()
                }))
            }
            KeyCommand::Enroll { user, label, .. } => {
                let credential = credential.ok_or(ShellError::KeySourceRequired)?;
                let challenge = client
                    .begin_auth_key_enrollment(user.as_deref(), credential, label)
                    .await?;
                let signature = client
                    .sign_enrollment(user.as_deref(), credential, &challenge)
                    .await?;
                let added = client
                    .add_auth_key(
                        user.as_deref(),
                        &challenge.challenge_id,
                        credential,
                        signature,
                    )
                    .await?;
                Ok(key_record(&added))
            }
            KeyCommand::Revoke { kid, user, .. } => {
                let revoked = client.revoke_auth_key(user.as_deref(), kid).await?;
                Ok(json!({ "revoked": output::sanitize(&revoked) }))
            }
        }
    }
}

/// Optional target-user name: non-empty, bounded, no control characters.
fn valid_user(user: &str) -> bool {
    !user.is_empty() && user.len() <= MAX_USER_BYTES && !user.chars().any(char::is_control)
}

/// Key id: 1..=64 ASCII alphanumerics, `-` or `_` (mirrors the profile
/// `kid` validation).
fn valid_kid(kid: &str) -> bool {
    !kid.is_empty()
        && kid.len() <= MAX_KID_BYTES
        && kid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Enrollment label: bounded, no control characters (an empty label is the
/// grammar default).
fn valid_label(label: &str) -> bool {
    label.len() <= MAX_LABEL_BYTES && !label.chars().any(char::is_control)
}

/// STRICT projection of one `AuthKeyView`; every peer string is sanitized
/// and the private key material is never part of the record.
fn key_record(view: &AuthKeyView) -> Value {
    json!({
        "kid": output::sanitize(&view.kid),
        "algorithm": match view.algorithm {
            AuthKeyAlgorithm::Ed25519 => "ed25519",
        },
        "public_key_hex": hex(&view.public_key),
        "fingerprint": output::sanitize(&view.fingerprint),
        "label": output::sanitize(&view.label),
        "created_at_ns": view.created_at_ns,
        "revoked_at_ns": view.revoked_at_ns,
        "credential_version": view.credential_version,
    })
}

/// Lowercase hex of the public key bytes.
fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
#[path = "../../tests/commands/keys_tests.rs"]
mod keys_tests;
