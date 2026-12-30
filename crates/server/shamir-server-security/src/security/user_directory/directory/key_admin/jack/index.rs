//! Concurrent index of currently usable Jack authentication keys.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use fjall::Keyspace;
use scc::hash_index::Entry as IndexEntry;
use scc::{HashIndex, HashMap as SccHashMap};
use shamir_collections::THasher;
use shamir_connect::common::error::{Error, Result};
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;

use crate::auth_keys::record::decode_auth_key;
use crate::user_directory::jack_key_id::{jack_key_id, JackKeyLookup, JackKeyMatch, JackKeyRecall};
use crate::user_directory::record::strict_decode_user;

use super::FjallUserDirectory;

#[derive(Clone, PartialEq, Eq)]
struct JackKeyHint {
    user_id: [u8; 16],
    kid: String,
    public_key: [u8; 32],
    user_name: Arc<str>,
}

type AccountEntries = Vec<(String, JackKeyHint)>;

pub(super) struct JackIndex {
    by_key_id: HashIndex<String, Vec<JackKeyHint>, THasher>,
    by_user_id: SccHashMap<[u8; 16], Vec<String>, THasher>,
}

impl JackIndex {
    fn new() -> Self {
        Self {
            by_key_id: HashIndex::with_hasher(THasher::default()),
            by_user_id: SccHashMap::with_hasher(THasher::default()),
        }
    }
}

pub(super) type ActiveJackKeyIndex = OnceLock<JackIndex>;

impl FjallUserDirectory {
    /// Attach the active-key index with a single full scan of the directory.
    pub fn attach_jack_key_index(&self) -> Result<()> {
        if self.jack_key_index.get().is_some() {
            return Ok(());
        }
        let _guard = self.write_lock.lock();
        if self.jack_key_index.get().is_some() {
            return Ok(());
        }
        let index = build_index(&self.users, &self.auth_keys)?;
        let _ = self.jack_key_index.set(index);
        Ok(())
    }

    /// Refresh only the touched accounts after their writer releases the lock.
    pub(super) fn refresh_jack_accounts(&self, accounts: &[[u8; 16]]) {
        if self.jack_key_index.get().is_none() {
            return;
        }
        let _guard = self.write_lock.lock();
        let Some(index) = self.jack_key_index.get() else {
            return;
        };
        for user_id in accounts {
            let entries = self.read_jack_account(user_id).unwrap_or_default();
            replace_account(index, user_id, entries);
        }
    }

    /// What the index remembers of an identifier. Reads no store, so it can be asked before
    /// the caller has proven anything.
    pub fn recall_jack_key(&self, key_id: &str) -> JackKeyRecall {
        let recall = |_: &String, hints: &Vec<JackKeyHint>| match hints.as_slice() {
            [] => JackKeyRecall::Absent,
            [first, others @ ..] if others.iter().all(|hint| hint.user_id == first.user_id) => {
                JackKeyRecall::One {
                    public_key: first.public_key,
                    user_name: Arc::clone(&first.user_name),
                }
            }
            hints => {
                let names = hints.iter().map(|hint| Arc::clone(&hint.user_name));
                let mut user_names: Vec<_> = names.collect();
                user_names.dedup();
                JackKeyRecall::Ambiguous { user_names }
            }
        };
        self.jack_key_index
            .get()
            .and_then(|index| index.by_key_id.peek_with(key_id, recall))
            .unwrap_or(JackKeyRecall::Absent)
    }

    /// Resolve an identifier after rechecking each hint against authoritative state.
    pub fn lookup_jack_key(&self, key_id: &str) -> JackKeyLookup {
        let Some(index) = self.jack_key_index.get() else {
            return JackKeyLookup::Absent;
        };
        let Some(hints) = index
            .by_key_id
            .peek_with(key_id, |_, entries| entries.clone())
        else {
            return JackKeyLookup::Absent;
        };

        let mut current = Vec::new();
        for hint in hints {
            let Some(state) = self.state_by_user_id(&hint.user_id) else {
                continue;
            };
            if state.user_id != hint.user_id || state.disabled || state.credentials_quarantined {
                continue;
            }
            let Ok(Some(record)) = self.lookup_auth_key(&hint.user_id, &hint.kid) else {
                continue;
            };
            if !record.is_active()
                || record.kid != hint.kid
                || record.credential_version != state.credential_epoch
                || record.algorithm != AuthKeyAlgorithm::Ed25519
            {
                continue;
            }
            let Ok(public_key) = <[u8; 32]>::try_from(record.public_key.as_slice()) else {
                continue;
            };
            if jack_key_id(&public_key) != key_id {
                continue;
            }
            current.push(JackKeyMatch {
                user_id: hint.user_id,
                kid: record.kid,
                public_key,
                credential_epoch: state.credential_epoch,
            });
        }
        current.sort_unstable_by(|left, right| {
            left.user_id
                .cmp(&right.user_id)
                .then_with(|| left.kid.cmp(&right.kid))
        });
        current.dedup_by(|right, left| right.user_id == left.user_id);

        match current.as_slice() {
            [] => JackKeyLookup::Absent,
            [entry] => JackKeyLookup::One {
                user_id: entry.user_id,
                kid: entry.kid.clone(),
                public_key: entry.public_key,
                credential_epoch: entry.credential_epoch,
            },
            entries => JackKeyLookup::Ambiguous {
                user_ids: entries.iter().map(|entry| entry.user_id).collect(),
            },
        }
    }

    fn read_jack_account(&self, user_id: &[u8; 16]) -> Option<AccountEntries> {
        let username = match self.user_id_index.get(user_id) {
            Ok(Some(value)) => match String::from_utf8(value.as_ref().to_vec()) {
                Ok(username) => username,
                Err(error) => {
                    tracing::warn!(user_id = ?user_id, %error, "Jack-key index username decode failed");
                    return None;
                }
            },
            Ok(None) => return None,
            Err(error) => {
                tracing::warn!(user_id = ?user_id, %error, "Jack-key index user-id read failed");
                return None;
            }
        };
        let user_blob = match self.users.get(username.as_bytes()) {
            Ok(Some(value)) => value,
            Ok(None) => return None,
            Err(error) => {
                tracing::warn!(user_id = ?user_id, %error, "Jack-key index user read failed");
                return None;
            }
        };
        let Ok(user) = strict_decode_user(user_blob.as_ref()) else {
            tracing::warn!(user_id = ?user_id, "Jack-key index user record decode failed");
            return None;
        };
        if user.user_id_array() != Some(*user_id) || user.disabled || user.credentials_quarantined {
            return None;
        }

        let user_name: Arc<str> = username.into();
        let mut entries = Vec::new();
        for guard in self.auth_keys.prefix(&user_id[..]) {
            let (stored_key, value) = match guard.into_inner() {
                Ok(pair) => pair,
                Err(error) => {
                    tracing::warn!(user_id = ?user_id, %error, "Jack-key index key read failed");
                    return None;
                }
            };
            let raw_key = stored_key.as_ref();
            let Some(kid_bytes) = raw_key.get(user_id.len()..) else {
                tracing::warn!(user_id = ?user_id, "Jack-key index encountered a malformed key id");
                return None;
            };
            let Ok(kid) = std::str::from_utf8(kid_bytes) else {
                tracing::warn!(user_id = ?user_id, "Jack-key index encountered a non-UTF-8 key id");
                return None;
            };
            let Ok(record) = decode_auth_key(kid, value.as_ref()) else {
                tracing::warn!(user_id = ?user_id, kid, "Jack-key index encountered a malformed key record");
                return None;
            };
            if record.algorithm == AuthKeyAlgorithm::Ed25519 {
                let Ok(public_key) = <[u8; 32]>::try_from(record.public_key.as_slice()) else {
                    tracing::warn!(user_id = ?user_id, kid, "Jack-key index encountered a malformed Ed25519 key");
                    return None;
                };
                if !record.is_active() || record.credential_version != user.credential_epoch {
                    continue;
                }
                entries.push((
                    jack_key_id(&public_key),
                    JackKeyHint {
                        user_id: *user_id,
                        kid: record.kid,
                        public_key,
                        user_name: Arc::clone(&user_name),
                    },
                ));
            }
        }
        Some(entries)
    }

    #[cfg(test)]
    fn jack_snapshot(&self) -> Vec<(String, [u8; 16], String)> {
        let Some(index) = self.jack_key_index.get() else {
            return Vec::new();
        };
        let mut snapshot = Vec::new();
        index.by_key_id.iter_sync(|key_id, hints| {
            snapshot.extend(
                hints
                    .iter()
                    .map(|hint| (key_id.clone(), hint.user_id, hint.kid.clone())),
            );
            true
        });
        snapshot.sort_unstable();
        snapshot
    }
}

struct BuildAccount {
    user_name: Arc<str>,
    credential_epoch: u64,
    disabled: bool,
    quarantined: bool,
    entries: AccountEntries,
    malformed_key: bool,
}

/// Derive the initial index. A malformed key record invalidates its account.
fn build_index(users: &Keyspace, auth_keys: &Keyspace) -> Result<JackIndex> {
    let index = JackIndex::new();
    let mut users_by_id = BTreeMap::new();
    for guard in users.iter() {
        let (name, blob) = guard
            .into_inner()
            .map_err(|error| Error::Encoding(format!("Jack-key index users iteration: {error}")))?;
        let Ok(user_name) = std::str::from_utf8(name.as_ref()) else {
            tracing::warn!("Jack-key index username decode failed");
            continue;
        };
        let user = match strict_decode_user(blob.as_ref()) {
            Ok(user) => user,
            Err(_) => {
                tracing::warn!("Jack-key index user record decode failed");
                continue;
            }
        };
        let Some(user_id) = user.user_id_array() else {
            continue;
        };
        users_by_id.insert(
            user_id,
            BuildAccount {
                user_name: user_name.into(),
                credential_epoch: user.credential_epoch,
                disabled: user.disabled,
                quarantined: user.credentials_quarantined,
                entries: Vec::new(),
                malformed_key: false,
            },
        );
    }

    for guard in auth_keys.iter() {
        let (stored_key, value) = guard
            .into_inner()
            .map_err(|error| Error::Encoding(format!("Jack-key index key iteration: {error}")))?;
        let raw_key = stored_key.as_ref();
        if raw_key.len() < 16 {
            continue;
        }
        let mut user_id = [0u8; 16];
        user_id.copy_from_slice(&raw_key[..16]);
        let Some(account) = users_by_id.get_mut(&user_id) else {
            continue;
        };
        let Some(kid_bytes) = raw_key.get(16..) else {
            tracing::warn!(user_id = ?user_id, "Jack-key index encountered a malformed key id");
            account.malformed_key = true;
            continue;
        };
        let Ok(kid) = std::str::from_utf8(kid_bytes) else {
            tracing::warn!(user_id = ?user_id, "Jack-key index encountered a non-UTF-8 key id");
            account.malformed_key = true;
            continue;
        };
        let Ok(record) = decode_auth_key(kid, value.as_ref()) else {
            tracing::warn!(user_id = ?user_id, kid, "Jack-key index encountered a malformed key record");
            account.malformed_key = true;
            continue;
        };
        if record.algorithm == AuthKeyAlgorithm::Ed25519 {
            let Ok(public_key) = <[u8; 32]>::try_from(record.public_key.as_slice()) else {
                tracing::warn!(user_id = ?user_id, kid, "Jack-key index encountered a malformed Ed25519 key");
                account.malformed_key = true;
                continue;
            };
            if record.is_active()
                && !account.disabled
                && !account.quarantined
                && record.credential_version == account.credential_epoch
            {
                account.entries.push((
                    jack_key_id(&public_key),
                    JackKeyHint {
                        user_id,
                        kid: record.kid,
                        public_key,
                        user_name: Arc::clone(&account.user_name),
                    },
                ));
            }
        }
    }

    for (user_id, account) in users_by_id {
        let entries = if account.malformed_key {
            Vec::new()
        } else {
            account.entries
        };
        replace_account(&index, &user_id, entries);
    }
    Ok(index)
}

/// Replace one account's membership atomically within each affected key entry.
fn replace_account(index: &JackIndex, user_id: &[u8; 16], entries: AccountEntries) {
    let old_key_ids = index
        .by_user_id
        .read_sync(user_id, |_, key_ids| key_ids.clone())
        .unwrap_or_default();
    let new_key_ids: BTreeSet<_> = entries.iter().map(|(key_id, _)| key_id.clone()).collect();
    let affected_key_ids: BTreeSet<_> = old_key_ids
        .into_iter()
        .chain(new_key_ids.iter().cloned())
        .collect();

    for key_id in affected_key_ids {
        let replacements = entries
            .iter()
            .filter_map(|(entry_key_id, hint)| (entry_key_id == &key_id).then_some(hint.clone()))
            .collect();
        replace_key_membership(index, &key_id, user_id, replacements);
    }

    let key_ids: Vec<_> = new_key_ids.into_iter().collect();
    if key_ids.is_empty() {
        let _ = index.by_user_id.remove_sync(user_id);
    } else if index
        .by_user_id
        .update_sync(user_id, |_, current| *current = key_ids.clone())
        .is_none()
    {
        let _ = index.by_user_id.insert_sync(*user_id, key_ids);
    }
}

fn replace_key_membership(
    index: &JackIndex,
    key_id: &str,
    user_id: &[u8; 16],
    replacements: Vec<JackKeyHint>,
) {
    match index.by_key_id.entry_sync(key_id.to_owned()) {
        IndexEntry::Occupied(mut occupied) => {
            let mut hints = occupied.get().clone();
            hints.retain(|hint| hint.user_id != *user_id);
            hints.extend(replacements);
            hints.sort_unstable_by(|left, right| {
                left.user_id
                    .cmp(&right.user_id)
                    .then_with(|| left.kid.cmp(&right.kid))
            });
            hints.dedup_by(|right, left| right.user_id == left.user_id && right.kid == left.kid);
            if hints.is_empty() {
                occupied.remove_entry();
            } else {
                occupied.update(hints);
            }
        }
        IndexEntry::Vacant(vacant) if !replacements.is_empty() => {
            let _ = vacant.insert_entry(replacements);
        }
        IndexEntry::Vacant(_) => {}
    }
}

#[cfg(test)]
#[path = "tests/mod.rs"]
mod tests;
