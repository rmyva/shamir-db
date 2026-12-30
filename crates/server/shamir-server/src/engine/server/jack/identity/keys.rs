//! The login keys of the user directory as the key store of the transport.

use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use shamir_connect::common::time::{ns, UnixNanos};
use shamir_transport_jack::{JackKey, JackKeyStore};

use super::super::observe::count_ambiguous_key;
use crate::user_directory::{FjallUserDirectory, JackKeyLookup, JackKeyRecall};

/// The account behind a key id and its key, as the directory has them now.
#[derive(Debug)]
pub(in crate::engine::server::jack) struct KeyHolder {
    pub(in crate::engine::server::jack) user_id: [u8; 16],
    pub(in crate::engine::server::jack) kid: String,
    pub(in crate::engine::server::jack) public_key: [u8; 32],
    pub(in crate::engine::server::jack) credential_epoch: u64,
}

/// The keys of the directory. Before the signature is checked they come from
/// memory, afterwards from the stored account and key.
pub(in crate::engine::server::jack) struct DirectoryKeys {
    user_dir: Arc<FjallUserDirectory>,
    /// When the last ambiguous key was logged.
    ambiguous_logged_ns: AtomicU64,
    /// Stands for the name of an account that is not there.
    nobody: Arc<str>,
}

impl DirectoryKeys {
    pub(in crate::engine::server::jack) fn new(user_dir: Arc<FjallUserDirectory>) -> Self {
        Self {
            user_dir,
            ambiguous_logged_ns: AtomicU64::new(0),
            nobody: Arc::from("nobody"),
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
                let states = user_ids.iter();
                let states = states.filter_map(|id| self.user_dir.state_by_user_id(id));
                let names: Vec<Arc<str>> = states.map(|state| state.username.into()).collect();
                self.report_ambiguous(&names);
                None
            }
        }
    }

    /// The key id is asked for before the signature is checked, so whoever knows
    /// it can cause this: every use is counted, one a minute is logged.
    fn report_ambiguous(&self, accounts: &[Arc<str>]) {
        count_ambiguous_key();
        let Ok(now) = UnixNanos::try_now() else {
            return;
        };
        let due = |logged: u64| (now.0.saturating_sub(logged) >= ns::MINUTE).then_some(now.0);
        let taken =
            self.ambiguous_logged_ns
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, due);
        if taken.is_ok() {
            tracing::warn!(
                ?accounts,
                "mcp-jack key refused: more than one account has it active; revoke it at all but \
                 one"
            );
        }
    }
}

/// Asked before anything of a request is proven, so it reads no store and does
/// the same work for a key that is not there. What it says is checked again by
/// [`DirectoryKeys::holder`] when the request is dispatched.
impl JackKeyStore for DirectoryKeys {
    fn lookup(&self, key_id: &str) -> Option<JackKey> {
        let (known, public_key, user_name) = match self.user_dir.recall_jack_key(key_id) {
            JackKeyRecall::One {
                public_key,
                user_name,
            } => (true, public_key, user_name),
            JackKeyRecall::Absent => (false, [0; 32], Arc::clone(&self.nobody)),
            JackKeyRecall::Ambiguous { user_names } => {
                self.report_ambiguous(&user_names);
                (false, [0; 32], Arc::clone(&self.nobody))
            }
        };
        let key = black_box(JackKey {
            key_id: key_id.to_owned(),
            public_key,
            user_name: user_name.as_ref().to_owned(),
        });
        known.then_some(key)
    }
}
