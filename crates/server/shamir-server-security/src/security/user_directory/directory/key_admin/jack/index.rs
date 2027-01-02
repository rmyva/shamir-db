//! Concurrent index of current Jack authentication key records.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use fjall::Keyspace;
use scc::hash_index::Entry as IndexEntry;
use scc::{HashIndex, HashMap as SccHashMap};
use shamir_collections::THasher;
use shamir_connect::common::error::{Error, Result};
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;

use crate::auth_keys::record::decode_auth_key;
use crate::user_directory::jack_key_id::{jack_key_id, JackKeyLookup, JackKeyRecall};
use crate::user_directory::record::strict_decode_user;

use super::FjallUserDirectory;

#[derive(Clone, PartialEq, Eq)]
struct JackKeyHint {
    user_id: [u8; 16],
    kid: String,
    public_key: [u8; 32],
    user_name: Arc<str>,
    active: bool,
    revoked_at_ns: Option<u64>,
}

type AccountEntries = Vec<(String, JackKeyHint)>;
type InactiveHintOrder = (u64, String, [u8; 16], String);

const MAX_RETAINED_INACTIVE_HINTS: usize = 4096;

/// Bounds revoked-record staging during scans, before account replacement.
struct InactiveHintStaging {
    limit: usize,
    by_pair: BTreeMap<([u8; 16], String), (String, JackKeyHint)>,
    order: BTreeSet<InactiveHintOrder>,
}

impl InactiveHintStaging {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            by_pair: BTreeMap::new(),
            order: BTreeSet::new(),
        }
    }

    fn stage_inactive(&mut self, key_id: String, hint: JackKeyHint) {
        let pair = (hint.user_id, key_id.clone());
        if self.limit == 0 {
            return;
        }
        let existing = self.by_pair.get(&pair).map(|(_, current)| current.clone());
        if let Some(current) = existing {
            if !inactive_hint_is_newer(&hint, &current) {
                return;
            }
            self.remove_pair(&pair);
        }
        if self.by_pair.len() == self.limit {
            if self
                .order
                .first()
                .is_some_and(|oldest| inactive_order_key(&key_id, &hint) <= *oldest)
            {
                return;
            }
            let Some((_, oldest_key_id, oldest_user_id, _)) = self.order.pop_first() else {
                return;
            };
            self.by_pair.remove(&(oldest_user_id, oldest_key_id));
        }
        self.order.insert(inactive_order_key(&key_id, &hint));
        self.by_pair.insert(pair, (key_id, hint));
    }

    fn remove_pair(&mut self, pair: &([u8; 16], String)) {
        if let Some((key_id, hint)) = self.by_pair.remove(pair) {
            self.order.remove(&inactive_order_key(&key_id, &hint));
        }
    }

    fn into_entries(self) -> impl Iterator<Item = (String, JackKeyHint)> {
        self.by_pair.into_values()
    }
}

fn inactive_hint_is_newer(candidate: &JackKeyHint, current: &JackKeyHint) -> bool {
    candidate.revoked_at_ns > current.revoked_at_ns
        || (candidate.revoked_at_ns == current.revoked_at_ns && candidate.kid < current.kid)
}

#[derive(Clone)]
struct JackKeyIdEntry {
    hints: Arc<[JackKeyHint]>,
    active_hints: Arc<[JackKeyHint]>,
    active_user_ids: Arc<[[u8; 16]]>,
    recall: JackKeyRecall,
}

pub(super) struct JackIndex {
    by_key_id: HashIndex<String, JackKeyIdEntry, THasher>,
    by_user_id: SccHashMap<[u8; 16], Vec<String>, THasher>,
    inactive_order: SccHashMap<(), BTreeSet<InactiveHintOrder>, THasher>,
    inactive_hint_count: AtomicUsize,
    #[cfg(test)]
    published_inactive_hint_count: AtomicUsize,
    #[cfg(test)]
    published_inactive_hint_peak: AtomicUsize,
    #[cfg(test)]
    removed_membership_filter_count: AtomicUsize,
}

impl JackIndex {
    fn new() -> Self {
        Self {
            by_key_id: HashIndex::with_hasher(THasher::default()),
            by_user_id: SccHashMap::with_hasher(THasher::default()),
            inactive_order: SccHashMap::with_hasher(THasher::default()),
            inactive_hint_count: AtomicUsize::new(0),
            #[cfg(test)]
            published_inactive_hint_count: AtomicUsize::new(0),
            #[cfg(test)]
            published_inactive_hint_peak: AtomicUsize::new(0),
            #[cfg(test)]
            removed_membership_filter_count: AtomicUsize::new(0),
        }
    }
}

pub(super) type ActiveJackKeyIndex = OnceLock<JackIndex>;

impl FjallUserDirectory {
    /// Attach the Jack-key index with a single full scan of the directory.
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
        self.jack_key_index
            .get()
            .and_then(|index| {
                index
                    .by_key_id
                    .peek_with(key_id, |_, entry| entry.recall.clone())
            })
            .unwrap_or(JackKeyRecall::Absent)
    }

    /// Resolve an identifier after rechecking each hint against authoritative state.
    pub fn lookup_jack_key(&self, key_id: &str) -> JackKeyLookup {
        let Some(index) = self.jack_key_index.get() else {
            return JackKeyLookup::Absent;
        };
        let Some((active_user_ids, active_hints)) =
            index.by_key_id.peek_with(key_id, |_, entry| {
                (
                    Arc::clone(&entry.active_user_ids),
                    Arc::clone(&entry.active_hints),
                )
            })
        else {
            return JackKeyLookup::Absent;
        };
        let hint = match active_user_ids.as_ref() {
            [] => return JackKeyLookup::Absent,
            [_] => {
                let Some(hint) = active_hints.first() else {
                    return JackKeyLookup::Absent;
                };
                hint
            }
            _ => {
                return JackKeyLookup::Ambiguous {
                    user_ids: active_user_ids,
                };
            }
        };

        let Some(state) = self.state_by_user_id(&hint.user_id) else {
            return JackKeyLookup::Absent;
        };
        if state.user_id != hint.user_id || state.disabled || state.credentials_quarantined {
            return JackKeyLookup::Absent;
        }
        let Ok(Some(record)) = self.lookup_auth_key(&hint.user_id, &hint.kid) else {
            return JackKeyLookup::Absent;
        };
        if !record.is_active()
            || record.kid != hint.kid
            || record.credential_version != state.credential_epoch
            || record.algorithm != AuthKeyAlgorithm::Ed25519
        {
            return JackKeyLookup::Absent;
        }
        let Ok(public_key) = <[u8; 32]>::try_from(record.public_key.as_slice()) else {
            return JackKeyLookup::Absent;
        };
        if jack_key_id(&public_key) != key_id {
            return JackKeyLookup::Absent;
        }
        JackKeyLookup::One {
            user_id: hint.user_id,
            kid: record.kid,
            public_key,
            credential_epoch: state.credential_epoch,
        }
    }

    fn read_jack_account(&self, user_id: &[u8; 16]) -> Option<AccountEntries> {
        let username = match self.user_id_index.get(user_id) {
            Ok(Some(value)) => String::from_utf8(value.as_ref().to_vec()).ok()?,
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
        let user = strict_decode_user(user_blob.as_ref()).ok()?;
        if user.user_id_array() != Some(*user_id) {
            return None;
        }
        let user_name: Arc<str> = username.into();
        let mut entries = Vec::new();
        // Active entries are not subject to the revoked-hint retention cap.
        for guard in self.auth_keys.prefix(&user_id[..]) {
            let (stored_key, value) = guard.into_inner().ok()?;
            let kid = std::str::from_utf8(stored_key.as_ref().get(user_id.len()..)?).ok()?;
            let record = decode_auth_key(kid, value.as_ref()).ok()?;
            if record.algorithm != AuthKeyAlgorithm::Ed25519
                || !record.is_active()
                || record.credential_version != user.credential_epoch
                || user.disabled
                || user.credentials_quarantined
            {
                continue;
            }
            let public_key = <[u8; 32]>::try_from(record.public_key.as_slice()).ok()?;
            entries.push((
                jack_key_id(&public_key),
                JackKeyHint {
                    user_id: *user_id,
                    kid: record.kid,
                    public_key,
                    user_name: Arc::clone(&user_name),
                    active: true,
                    revoked_at_ns: None,
                },
            ));
        }
        let mut inactive = InactiveHintStaging::new(MAX_RETAINED_INACTIVE_HINTS);
        for guard in self.auth_keys.prefix(&user_id[..]) {
            let (stored_key, value) = guard.into_inner().ok()?;
            let kid = std::str::from_utf8(stored_key.as_ref().get(user_id.len()..)?).ok()?;
            let record = decode_auth_key(kid, value.as_ref()).ok()?;
            if record.algorithm != AuthKeyAlgorithm::Ed25519 || record.is_active() {
                continue;
            }
            let public_key = <[u8; 32]>::try_from(record.public_key.as_slice()).ok()?;
            let key_id = jack_key_id(&public_key);
            if entries
                .iter()
                .any(|(active_key_id, hint)| hint.active && active_key_id == &key_id)
            {
                continue;
            }
            inactive.stage_inactive(
                key_id,
                JackKeyHint {
                    user_id: *user_id,
                    kid: record.kid,
                    public_key,
                    user_name: Arc::clone(&user_name),
                    active: false,
                    revoked_at_ns: record.revoked_at_ns,
                },
            );
        }
        entries.extend(inactive.into_entries());
        Some(entries)
    }

    #[cfg(test)]
    fn jack_snapshot(&self) -> Vec<(String, [u8; 16], String)> {
        let Some(index) = self.jack_key_index.get() else {
            return Vec::new();
        };
        let mut snapshot = Vec::new();
        index.by_key_id.iter_sync(|key_id, entry| {
            snapshot.extend(
                entry
                    .hints
                    .iter()
                    .filter(|hint| hint.active)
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
            continue;
        };
        let Ok(user) = strict_decode_user(blob.as_ref()) else {
            continue;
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
    // Validate accounts first: malformed entries invalidate their account without displacing valid recall hints.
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
        if account.malformed_key {
            continue;
        }
        let Some(kid_bytes) = raw_key.get(16..) else {
            account.malformed_key = true;
            continue;
        };
        let Ok(kid) = std::str::from_utf8(kid_bytes) else {
            account.malformed_key = true;
            continue;
        };
        let Ok(record) = decode_auth_key(kid, value.as_ref()) else {
            account.malformed_key = true;
            continue;
        };
        if record.algorithm == AuthKeyAlgorithm::Ed25519
            && <[u8; 32]>::try_from(record.public_key.as_slice()).is_err()
        {
            account.malformed_key = true;
        }
    }
    // Active keys are not subject to inactive retention.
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
        if account.malformed_key {
            continue;
        }
        let kid = std::str::from_utf8(raw_key.get(16..).expect("validated key id"))
            .expect("validated UTF-8 key id");
        let record = decode_auth_key(kid, value.as_ref()).expect("validated key record");
        if record.algorithm != AuthKeyAlgorithm::Ed25519
            || !record.is_active()
            || record.credential_version != account.credential_epoch
            || account.disabled
            || account.quarantined
        {
            continue;
        }
        let public_key =
            <[u8; 32]>::try_from(record.public_key.as_slice()).expect("validated Ed25519 key");
        account.entries.push((
            jack_key_id(&public_key),
            JackKeyHint {
                user_id,
                kid: record.kid,
                public_key,
                user_name: Arc::clone(&account.user_name),
                active: true,
                revoked_at_ns: None,
            },
        ));
    }
    // Deduplicate and globally cap inactive hints as they are scanned.
    let mut staged = InactiveHintStaging::new(MAX_RETAINED_INACTIVE_HINTS);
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
        let Some(account) = users_by_id.get(&user_id) else {
            continue;
        };
        if account.malformed_key {
            continue;
        }
        let kid = std::str::from_utf8(raw_key.get(16..).expect("validated key id"))
            .expect("validated UTF-8 key id");
        let record = decode_auth_key(kid, value.as_ref()).expect("validated key record");
        if record.algorithm != AuthKeyAlgorithm::Ed25519 || record.is_active() {
            continue;
        }
        let public_key =
            <[u8; 32]>::try_from(record.public_key.as_slice()).expect("validated Ed25519 key");
        let key_id = jack_key_id(&public_key);
        if account
            .entries
            .iter()
            .any(|(active_key_id, hint)| hint.active && active_key_id == &key_id)
        {
            continue;
        }
        staged.stage_inactive(
            key_id,
            JackKeyHint {
                user_id,
                kid: record.kid,
                public_key,
                user_name: Arc::clone(&account.user_name),
                active: false,
                revoked_at_ns: record.revoked_at_ns,
            },
        );
    }
    for (key_id, hint) in staged.into_entries() {
        if let Some(account) = users_by_id.get_mut(&hint.user_id) {
            account.entries.push((key_id, hint));
        }
    }
    for (user_id, account) in users_by_id {
        replace_account(
            &index,
            &user_id,
            if account.malformed_key {
                Vec::new()
            } else {
                account.entries
            },
        );
    }
    Ok(index)
}

/// Replace one account's membership atomically within each affected key entry.
/// Callers serialize replacements with the directory writer lock. Revoked hints
/// are deduplicated per account/key and retained globally by newest revocation time.
fn replace_account(index: &JackIndex, user_id: &[u8; 16], entries: AccountEntries) {
    replace_account_with_limit(index, user_id, entries, MAX_RETAINED_INACTIVE_HINTS);
}

fn replace_account_with_limit(
    index: &JackIndex,
    user_id: &[u8; 16],
    entries: AccountEntries,
    inactive_limit: usize,
) {
    let mut entries_by_key: BTreeMap<String, Vec<JackKeyHint>> = BTreeMap::new();
    for (key_id, hint) in entries {
        entries_by_key.entry(key_id).or_default().push(hint);
    }
    for hints in entries_by_key.values_mut() {
        dedup_account_hints(hints);
    }
    let old_key_ids = index
        .by_user_id
        .read_sync(user_id, |_, ids| ids.clone())
        .unwrap_or_default();
    let affected: BTreeSet<_> = old_key_ids
        .into_iter()
        .chain(entries_by_key.keys().cloned())
        .collect();
    let mut order_entry = index.inactive_order.entry_sync(()).or_default();
    let order = order_entry.get_mut();
    let mut planned = BTreeMap::new();
    for key_id in &affected {
        let replacements = entries_by_key.remove(key_id).unwrap_or_default();
        let old_hints = index
            .by_key_id
            .peek_with(key_id, |_, entry| entry.hints.to_vec())
            .unwrap_or_default();
        for hint in old_hints.iter().filter(|hint| !hint.active) {
            order.remove(&inactive_order_key(key_id, hint));
        }
        let mut hints: Vec<_> = old_hints
            .into_iter()
            .filter(|hint| hint.user_id != *user_id)
            .collect();
        hints.extend(replacements);
        normalize_key_hints(&mut hints);
        for hint in hints.iter().filter(|hint| !hint.active) {
            order.insert(inactive_order_key(key_id, hint));
        }
        planned.insert(key_id.clone(), hints);
    }
    while order.len() > inactive_limit {
        let Some((time, key_id, expired_user_id, kid)) = order.pop_first() else {
            break;
        };
        let hints = planned.entry(key_id.clone()).or_insert_with(|| {
            index
                .by_key_id
                .peek_with(&key_id, |_, entry| entry.hints.to_vec())
                .unwrap_or_default()
        });
        hints.retain(|hint| {
            !(hint.user_id == expired_user_id
                && hint.kid == kid
                && !hint.active
                && hint.revoked_at_ns.unwrap_or_default() == time)
        });
    }

    // Publish all non-growing entries first: each per-key update remains atomic,
    // and no intermediate index can exceed the final inactive-hint limit.
    let mut publication: Vec<_> = planned
        .into_iter()
        .map(|(key_id, hints)| {
            let previous_inactive = index
                .by_key_id
                .peek_with(&key_id, |_, entry| {
                    entry.hints.iter().filter(|hint| !hint.active).count()
                })
                .unwrap_or_default();
            let final_inactive = hints.iter().filter(|hint| !hint.active).count();
            (final_inactive > previous_inactive, key_id, hints)
        })
        .collect();
    publication.sort_by_key(|(grows, _, _)| *grows);
    let mut removed_memberships = BTreeMap::<[u8; 16], BTreeSet<String>>::new();
    for (_, key_id, hints) in publication {
        let previous_users: BTreeSet<_> = index
            .by_key_id
            .peek_with(&key_id, |_, entry| {
                entry.hints.iter().map(|hint| hint.user_id).collect()
            })
            .unwrap_or_default();
        let remaining_users: BTreeSet<_> = hints.iter().map(|hint| hint.user_id).collect();
        store_key_entry(index, &key_id, hints);
        for removed_user in previous_users.difference(&remaining_users) {
            if removed_user != user_id {
                removed_memberships
                    .entry(*removed_user)
                    .or_default()
                    .insert(key_id.clone());
            }
        }
    }
    for (removed_user, removed_key_ids) in removed_memberships {
        #[cfg(test)]
        index
            .removed_membership_filter_count
            .fetch_add(1, Ordering::Relaxed);

        let mut remove_empty_mapping = false;
        let _ = index.by_user_id.update_sync(&removed_user, |_, key_ids| {
            key_ids.retain(|key_id| !removed_key_ids.contains(key_id));
            remove_empty_mapping = key_ids.is_empty();
        });
        if remove_empty_mapping {
            let _ = index.by_user_id.remove_sync(&removed_user);
        }
    }
    index
        .inactive_hint_count
        .store(order.len(), Ordering::Relaxed);
    let mut key_ids = Vec::new();
    for key_id in affected {
        if index
            .by_key_id
            .peek_with(&key_id, |_, entry| {
                entry.hints.iter().any(|hint| hint.user_id == *user_id)
            })
            .unwrap_or(false)
        {
            key_ids.push(key_id);
        }
    }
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

fn inactive_order_key(key_id: &str, hint: &JackKeyHint) -> InactiveHintOrder {
    (
        hint.revoked_at_ns.unwrap_or_default(),
        key_id.to_owned(),
        hint.user_id,
        hint.kid.clone(),
    )
}

fn dedup_account_hints(hints: &mut Vec<JackKeyHint>) {
    hints.sort_unstable_by(|left, right| {
        left.user_id
            .cmp(&right.user_id)
            .then_with(|| right.active.cmp(&left.active))
            .then_with(|| right.revoked_at_ns.cmp(&left.revoked_at_ns))
            .then_with(|| left.kid.cmp(&right.kid))
    });
    hints.dedup_by(|right, left| right.user_id == left.user_id);
}

fn normalize_key_hints(hints: &mut Vec<JackKeyHint>) {
    hints.sort_unstable_by(|left, right| {
        left.user_id
            .cmp(&right.user_id)
            .then_with(|| right.active.cmp(&left.active))
            .then_with(|| right.revoked_at_ns.cmp(&left.revoked_at_ns))
            .then_with(|| left.kid.cmp(&right.kid))
    });
    hints.dedup_by(|right, left| right.user_id == left.user_id && right.active == left.active);
    let active_users: BTreeSet<_> = hints
        .iter()
        .filter(|hint| hint.active)
        .map(|hint| hint.user_id)
        .collect();
    hints.retain(|hint| hint.active || !active_users.contains(&hint.user_id));
}

fn store_key_entry(index: &JackIndex, key_id: &str, hints: Vec<JackKeyHint>) {
    #[cfg(test)]
    let previous_inactive = index
        .by_key_id
        .peek_with(key_id, |_, entry| {
            entry.hints.iter().filter(|hint| !hint.active).count()
        })
        .unwrap_or_default();
    #[cfg(test)]
    let final_inactive = hints.iter().filter(|hint| !hint.active).count();

    let hints: Arc<[JackKeyHint]> = hints.into();
    let active_hints: Arc<[JackKeyHint]> = hints
        .iter()
        .filter(|hint| hint.active)
        .cloned()
        .collect::<Vec<_>>()
        .into();
    let active_user_ids: Arc<[[u8; 16]]> = active_hints
        .iter()
        .map(|hint| hint.user_id)
        .collect::<Vec<_>>()
        .into();
    let recall = make_recall(&hints);
    let entry = JackKeyIdEntry {
        hints: Arc::clone(&hints),
        active_hints,
        active_user_ids,
        recall,
    };
    match index.by_key_id.entry_sync(key_id.to_owned()) {
        IndexEntry::Occupied(occupied) if hints.is_empty() => {
            occupied.remove_entry();
        }
        IndexEntry::Occupied(mut occupied) => {
            occupied.update(entry);
        }
        IndexEntry::Vacant(vacant) if !hints.is_empty() => {
            let _ = vacant.insert_entry(entry);
        }
        IndexEntry::Vacant(_) => {}
    }
    #[cfg(test)]
    {
        let previous_count = index
            .published_inactive_hint_count
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                Some(count - previous_inactive + final_inactive)
            })
            .expect("published inactive count update");
        index.published_inactive_hint_peak.fetch_max(
            previous_count - previous_inactive + final_inactive,
            Ordering::Relaxed,
        );
    }
}

fn make_recall(hints: &[JackKeyHint]) -> JackKeyRecall {
    if let Some(first) = hints.iter().find(|hint| hint.active) {
        let mut names = BTreeMap::<[u8; 16], Arc<str>>::new();
        for hint in hints.iter().filter(|hint| hint.active) {
            names
                .entry(hint.user_id)
                .or_insert_with(|| Arc::clone(&hint.user_name));
        }
        if names.len() == 1 {
            JackKeyRecall::One {
                public_key: first.public_key,
                user_name: Arc::clone(&first.user_name),
                active: true,
                revoked_accounts: 0,
            }
        } else {
            JackKeyRecall::Ambiguous {
                user_names: names.into_values().collect::<Vec<_>>().into(),
            }
        }
    } else if let Some(newest) = hints.iter().max_by(|left, right| {
        left.revoked_at_ns
            .cmp(&right.revoked_at_ns)
            .then_with(|| left.user_id.cmp(&right.user_id))
            .then_with(|| left.kid.cmp(&right.kid))
    }) {
        JackKeyRecall::One {
            public_key: newest.public_key,
            user_name: Arc::clone(&newest.user_name),
            active: false,
            revoked_accounts: hints
                .iter()
                .map(|hint| hint.user_id)
                .collect::<BTreeSet<_>>()
                .len(),
        }
    } else {
        JackKeyRecall::Absent
    }
}

#[cfg(test)]
#[path = "tests/mod.rs"]
mod tests;
