//! The login keys of the user directory as the key store of the transport.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use shamir_connect::common::time::{ns, UnixNanos};
use shamir_transport_jack::{JackKey, JackKeyStore};

use super::super::observe::count_ambiguous_key;
use crate::user_directory::{FjallUserDirectory, JackKeyLookup};

/// The account behind a key id and its key, as the directory has them now.
#[derive(Debug)]
pub(in crate::engine::server::jack) struct KeyHolder {
    pub(in crate::engine::server::jack) user_id: [u8; 16],
    pub(in crate::engine::server::jack) kid: String,
    pub(in crate::engine::server::jack) public_key: [u8; 32],
    pub(in crate::engine::server::jack) credential_epoch: u64,
}

/// Looks keys up in the index of the directory, which checks each against the
/// stored account and key.
pub(in crate::engine::server::jack) struct DirectoryKeys {
    user_dir: Arc<FjallUserDirectory>,
    /// When the last ambiguous key was logged.
    ambiguous_logged_ns: AtomicU64,
}

impl DirectoryKeys {
    pub(in crate::engine::server::jack) fn new(user_dir: Arc<FjallUserDirectory>) -> Self {
        Self {
            user_dir,
            ambiguous_logged_ns: AtomicU64::new(0),
        }
    }

    /// Who may use the key now; `None` for an unknown, revoked or ambiguous
    /// one and for an account that may not log in.
    pub(in crate::engine::server::jack) fn holder(&self, key_id: &str) -> Option<KeyHolder> {
        match self.user_dir.lookup_jack_key(key_id) {
            JackKeyLookup::Absent => None,
            JackKeyLookup::One {
                user_id,
                kid,
                public_key,
                credential_epoch,
            } => Some(KeyHolder {
                user_id,
                kid,
                public_key,
                credential_epoch,
            }),
            JackKeyLookup::Ambiguous { user_ids } => {
                self.report_ambiguous(&user_ids);
                None
            }
        }
    }

    /// The key id is asked for before the signature is checked, so whoever knows
    /// it can cause this: every use is counted, one a minute is logged.
    fn report_ambiguous(&self, user_ids: &[[u8; 16]]) {
        count_ambiguous_key();
        let Ok(now) = UnixNanos::try_now() else {
            return;
        };
        let due = |logged: u64| (now.0.saturating_sub(logged) >= ns::MINUTE).then_some(now.0);
        let taken =
            self.ambiguous_logged_ns
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, due);
        if taken.is_err() {
            return;
        }
        let accounts: Vec<String> = user_ids
            .iter()
            .filter_map(|user_id| self.user_dir.state_by_user_id(user_id))
            .map(|state| state.username)
            .collect();
        tracing::warn!(
            ?accounts,
            "mcp-jack key refused: more than one account has it active; revoke it at all but one"
        );
    }
}

impl JackKeyStore for DirectoryKeys {
    fn lookup(&self, key_id: &str) -> Option<JackKey> {
        let holder = self.holder(key_id)?;
        let state = self.user_dir.state_by_user_id(&holder.user_id)?;
        Some(JackKey {
            key_id: key_id.to_owned(),
            public_key: holder.public_key,
            user_name: state.username,
        })
    }
}
