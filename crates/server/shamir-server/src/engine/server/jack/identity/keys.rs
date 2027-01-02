//! The login keys of the user directory as the key store of the transport.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use scc::hash_map::Entry;
use scc::HashMap;
use shamir_collections::THasher;
use shamir_connect::common::time::{ns, UnixNanos};
use shamir_connect::server::audit_chain::AuditChainWriter;
use shamir_transport_jack::{JackKey, JackKeyStore};

use super::super::observe::{audit_login_refused, count_ambiguous_key, subnet_name, Origin};
use crate::user_directory::{FjallUserDirectory, JackKeyLookup, JackKeyRecall};

/// The account behind a key id and its key, as the directory has them now.
#[derive(Debug)]
pub(in crate::engine::server::jack) struct KeyHolder {
    pub(in crate::engine::server::jack) user_id: [u8; 16],
    pub(in crate::engine::server::jack) kid: String,
    pub(in crate::engine::server::jack) public_key: [u8; 32],
    pub(in crate::engine::server::jack) credential_epoch: u64,
}

/// At most this many revoked key ids have an audit throttle entry.
const MAX_INACTIVE_AUDIT_KEYS: usize = 4096;

/// The keys of the directory. Before the signature is checked they come from
/// memory, afterwards from the stored account and key.
pub(in crate::engine::server::jack) struct DirectoryKeys {
    user_dir: Arc<FjallUserDirectory>,
    audit: Arc<AuditChainWriter>,
    ambiguous_logged_ns: AtomicU64,
    inactive_logged_ns: HashMap<String, u64, THasher>,
    inactive_key_count: AtomicUsize,
    inactive_cleanup_ns: AtomicU64,
}

impl DirectoryKeys {
    pub(in crate::engine::server::jack) fn new(
        user_dir: Arc<FjallUserDirectory>,
        audit: Arc<AuditChainWriter>,
    ) -> Self {
        Self {
            user_dir,
            audit,
            ambiguous_logged_ns: AtomicU64::new(0),
            inactive_logged_ns: HashMap::with_hasher(THasher::default()),
            inactive_key_count: AtomicUsize::new(0),
            inactive_cleanup_ns: AtomicU64::new(0),
        }
    }

    pub(in crate::engine::server::jack) fn report_inactive(&self, key_id: &str, peer: IpAddr) {
        let JackKeyRecall::One {
            user_name,
            active: false,
            revoked_accounts,
            ..
        } = self.user_dir.recall_jack_key(key_id)
        else {
            return;
        };
        let Ok(now) = UnixNanos::try_now() else {
            return;
        };
        let cleanup = self
            .inactive_cleanup_ns
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |last| {
                (now.0.saturating_sub(last) >= ns::MINUTE).then_some(now.0)
            })
            .is_ok();
        if cleanup {
            self.inactive_logged_ns.retain_sync(|_, logged_ns| {
                let keep = now.0.saturating_sub(*logged_ns) < ns::MINUTE;
                if !keep {
                    self.inactive_key_count.fetch_sub(1, Ordering::Relaxed);
                }
                keep
            });
        }
        let due = match self.inactive_logged_ns.entry_sync(key_id.to_owned()) {
            Entry::Occupied(mut occupied) => {
                if now.0.saturating_sub(*occupied.get()) < ns::MINUTE {
                    false
                } else {
                    *occupied.get_mut() = now.0;
                    true
                }
            }
            Entry::Vacant(vacant) => {
                if self
                    .inactive_key_count
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                        (count < MAX_INACTIVE_AUDIT_KEYS).then_some(count + 1)
                    })
                    .is_err()
                {
                    return;
                }
                let _entry = vacant.insert_entry(now.0);
                true
            }
        };
        if due {
            let subnet = subnet_name(peer);
            audit_login_refused(
                &self.audit,
                Origin {
                    user: user_name.as_ref(),
                    kid: key_id,
                    subnet: &subnet,
                    now_ns: now.0,
                },
                key_id,
                ("key_not_active", revoked_accounts),
            );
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
            JackKeyLookup::Ambiguous { .. } => {
                match self.user_dir.recall_jack_key(key_id) {
                    JackKeyRecall::Ambiguous { user_names } => self.report_ambiguous(&user_names),
                    _ => self.report_ambiguous(&[]),
                }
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
        match self.user_dir.recall_jack_key(key_id) {
            JackKeyRecall::One {
                public_key,
                user_name,
                ..
            } => Some(JackKey {
                key_id: key_id.to_owned(),
                public_key,
                user_name: user_name.as_ref().to_owned(),
            }),
            JackKeyRecall::Absent => None,
            JackKeyRecall::Ambiguous { user_names } => {
                self.report_ambiguous(&user_names);
                None
            }
        }
    }

    fn is_active(&self, key_id: &str) -> bool {
        matches!(
            self.user_dir.recall_jack_key(key_id),
            JackKeyRecall::One { active: true, .. }
        )
    }

    fn inactive_key_verified(&self, key_id: &str, _user_name: &str, peer: IpAddr) {
        self.report_inactive(key_id, peer);
    }
}
