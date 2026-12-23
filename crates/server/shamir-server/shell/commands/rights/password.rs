//! `password change`: the password of the logged-in account over the typed
//! `Client::change_password`. Both passwords come from the hidden prompt or
//! stdin; neither is ever on argv or in output.

use serde_json::{json, Value};
use shamir_client::ActiveKeysChoice;
use zeroize::Zeroizing;

use crate::shell::connect::SessionClient;
use crate::shell::output::ShellError;

/// `password change --active-keys keep_active|revoke_all [--yes]`
#[derive(Debug, Clone)]
pub(in crate::shell) struct PasswordChange {
    /// `--active-keys` as typed; `None` when the flag is absent.
    pub(in crate::shell) active_keys: Option<String>,
    pub(in crate::shell) yes: bool,
}

impl PasswordChange {
    /// Stable command id (JSON v1 `command` field).
    pub(in crate::shell) const ID: &'static str = "password change";
    /// Wire operation label (JSON v1 `op` field).
    pub(in crate::shell) const OP: &'static str = "ChangePasswordVerify";

    /// The mandatory key choice; there is no default.
    pub(in crate::shell) fn choice(&self) -> Result<ActiveKeysChoice, ShellError> {
        match self.active_keys.as_deref() {
            Some("keep_active") => Ok(ActiveKeysChoice::KeepActive),
            Some("revoke_all") => Ok(ActiveKeysChoice::RevokeAll),
            _ => Err(ShellError::ActiveKeysRequired),
        }
    }

    /// cancel-safe: NO — the change may already be committed; do not retry on
    /// timeout.
    pub(in crate::shell) async fn execute(
        &self,
        client: &SessionClient,
        old_password: Zeroizing<Vec<u8>>,
        new_password: Zeroizing<Vec<u8>>,
    ) -> Result<Value, ShellError> {
        let choice = self.choice()?;
        client
            .change_password(old_password, new_password, choice)
            .await?;
        Ok(json!({
            "active_keys": match choice {
                ActiveKeysChoice::KeepActive => "keep_active",
                ActiveKeysChoice::RevokeAll => "revoke_all",
            },
            "sessions_ended": true,
            "next": "log in again with the new password",
        }))
    }
}

#[cfg(test)]
#[path = "../../tests/password_tests.rs"]
mod password_tests;
