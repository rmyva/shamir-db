//! The [`FjallUserDirectory`] type itself: durable fjall-backed
//! [`UserDirectory`](shamir_connect::server::admin::UserDirectory)
//! implementation, its inherent helpers, and its trait impl.

use arc_swap::ArcSwapOption;
use fjall::{Database, Keyspace, KeyspaceCreateOptions, PersistMode};
use parking_lot::Mutex;
use scc::HashMap as SccHashMap;
use shamir_collections::THasher;
use shamir_types::access::principal64;
use std::path::Path;
#[cfg(any(test, feature = "test-hooks"))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use shamir_connect::common::error::{Error, Result};
use shamir_connect::server::admin::{ActiveKeys, UserDirectory};
use shamir_connect::server::changepw::ChangePwApply;
use shamir_connect::server::user_record::UserRecord;

use crate::background::BackgroundJobs;

use super::record::{
    project_user_ids_to_principal64, strict_decode_user, PersistedUser, StoredUserIdentity,
    UserDirectoryState, PRINCIPAL64_INDEX_KEYSPACE, USERS_KEYSPACE, USER_ID_INDEX_KEYSPACE,
};
use crate::auth_keys::record::{AUTH_KEYS_KEYSPACE, AUTH_KEY_AUDIT_KEYSPACE};

// Admin-mutation methods (`remove`, `set_superuser`, `set_replicator`,
// `insert_with_scope`, `insert_disabled_import`) live in this child module
// — a descendant of `directory`, so it sees the type's private fields
// (same pattern as `table_manager/operations`).
mod directory_admin;

// Key-administration methods (enroll/revoke/list, credential flags) live
// in this child module — another descendant of `directory`, so it sees the
// type's private fields (same pattern as `directory_admin`).
mod key_admin;

// Commit of a changed account together with its key records.
mod epoch_change;
#[path = "directory/key_admin/jack/index.rs"]
mod jack_key_index;

// What a write means for the account's live sessions.
mod session_fence;
pub use session_fence::SessionFence;

// ----------------------------------------------------------------------------
// FjallUserDirectory
// ----------------------------------------------------------------------------

/// Durable, fjall-backed [`UserDirectory`] implementation.
///
/// All mutating operations (`insert`, `remove`, `update_roles`,
/// `bump_tickets_invalid`) call `db.persist(PersistMode::SyncAll)` so the
/// journal is fsync'd before the call returns (spec §3.5 / §6.2 NORMATIVE).
pub struct FjallUserDirectory {
    db: Arc<Database>,
    users: Keyspace,
    user_id_index: Keyspace,
    principal64_index: Keyspace,
    /// Serialises read-modify-write paths so two concurrent admin ops
    /// targeting the same user cannot lose an update.
    write_lock: Mutex<()>,
    /// In-memory authoritative cache of `tickets_invalid_before_ns` keyed by
    /// `user_id` (16 bytes). Warmed once at `open` from the durable store and
    /// updated on every write that changes the field. This eliminates the
    /// per-request double-fjall-get + msgpack decode that the hot-path
    /// §7.5 validity check used to incur.
    ///
    /// SECURITY: this cache is the **authoritative** source for
    /// `tickets_invalid_before_ns_by_user_id`. A stale entry would cause a
    /// revoked ticket to be accepted. Correctness rests on:
    ///   1. Warm-all at `open` (every durable user is loaded).
    ///   2. Update-on-insert (value 0 for new users).
    ///   3. Update inside `read_modify_write` after successful persist.
    ///   4. Evict-on-`remove` (a stale entry surviving removal would resolve
    ///      a deleted account's user_id to a stale tib — reopening the exact
    ///      fail-open bug §"Fix the fail-open UserStateLookup adapter" closes
    ///      via a different path).
    ///
    /// A cold miss means "unknown user" → return 0 (the existing fail-open
    /// default for the §7.5 check; resume's `UserStateLookup` distinguishes
    /// unknown from known via [`FjallUserDirectory::state_by_user_id`]).
    tickets_cache: SccHashMap<[u8; 16], AtomicU64, THasher>,
    /// Count of persisted users with `superuser == true`, warmed once at
    /// `open()` and maintained by `remove()`. Guards the last-superuser
    /// removal in [`FjallUserDirectory::remove`]. `Relaxed` ordering is safe:
    /// the only mutators are `remove()` (under `write_lock`) and the
    /// single-threaded `open()` warm.
    superuser_count: AtomicU64,
    /// Keyspace for per-user authentication-key records (`auth_keys_v1`).
    auth_keys: Keyspace,
    /// Keyspace for key-administration audit records (`auth_key_audit_v1`).
    auth_audit: Keyspace,
    /// Concurrent index of active, current-epoch Ed25519 keys.
    jack_key_index: jack_key_index::ActiveJackKeyIndex,
    /// Monotonic audit sequence counter, warmed once at `open()` from the
    /// maximum sequence number durably stored in `auth_audit`.
    audit_seq: AtomicU64,
    /// Ends the sessions a write revokes; installed by the server.
    session_fence: ArcSwapOption<Box<dyn SessionFence>>,
    /// The detached work of the server that owns this directory: every
    /// producer of such work already holds the directory or is given this.
    background_jobs: Arc<BackgroundJobs>,
    /// Fails the fsync that follows a committed batch.
    #[cfg(any(test, feature = "test-hooks"))]
    persist_fault: AtomicBool,
    /// Fails a batch commit before it writes.
    #[cfg(any(test, feature = "test-hooks"))]
    commit_fault: AtomicBool,
}

impl core::fmt::Debug for FjallUserDirectory {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FjallUserDirectory")
            .field("db", &"<fjall::Database>")
            .finish()
    }
}

impl FjallUserDirectory {
    /// Open or create the database at `path`.
    ///
    /// On first use the keyspaces are created. Subsequent opens reuse the
    /// existing data — user records survive crash/restart — and re-run
    /// boot-time normalization (see the module-level doc), which is
    /// idempotent.
    pub fn open(path: impl AsRef<Path>) -> std::result::Result<Self, fjall::Error> {
        let db = Database::builder(path.as_ref()).open()?;
        let users = db.keyspace(USERS_KEYSPACE, KeyspaceCreateOptions::default)?;
        let user_id_index = db.keyspace(USER_ID_INDEX_KEYSPACE, KeyspaceCreateOptions::default)?;
        let principal64_index =
            db.keyspace(PRINCIPAL64_INDEX_KEYSPACE, KeyspaceCreateOptions::default)?;
        let auth_keys = db.keyspace(AUTH_KEYS_KEYSPACE, KeyspaceCreateOptions::default)?;
        let auth_audit = db.keyspace(AUTH_KEY_AUDIT_KEYSPACE, KeyspaceCreateOptions::default)?;

        // ---- Boot-time normalization (design §6 item 2) ----
        // Step 1: build the principal64 index from the (immutable) user_id
        // index. Pure re-projection every boot — fail-closed on a zero
        // projection (reserved for OWNER_SYSTEM) or a collision between two
        // distinct usernames. No "only if empty" guard: a partial/interrupted
        // prior boot must still re-derive correctly.
        let p64_entries = Self::collect_principal64_entries(&user_id_index)?;
        let mut p64_batch = db.batch();
        for (projected, username) in &p64_entries {
            let key = projected.to_be_bytes();
            p64_batch.insert(&principal64_index, &key[..], username.as_bytes());
        }
        p64_batch.commit()?;

        // Steps 2 + 3 + cache warm: a single pass over `users` that migrates
        // the legacy "superuser" role string into the flag, warms the
        // tickets cache, and counts superusers.
        let tickets_cache: SccHashMap<[u8; 16], AtomicU64, THasher> =
            SccHashMap::with_hasher(THasher::default());
        let superuser_count = Self::migrate_roles_and_warm(&db, &users, &tickets_cache)?;
        let audit_seq = Self::load_last_audit_seq(&auth_audit);

        Ok(Self {
            db: Arc::new(db),
            users,
            user_id_index,
            principal64_index,
            write_lock: Mutex::new(()),
            tickets_cache,
            superuser_count: AtomicU64::new(superuser_count),
            auth_keys,
            auth_audit,
            jack_key_index: Default::default(),
            audit_seq: AtomicU64::new(audit_seq),
            session_fence: ArcSwapOption::const_empty(),
            background_jobs: Arc::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            persist_fault: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-hooks"))]
            commit_fault: AtomicBool::new(false),
        })
    }

    /// The registry shutdown waits on; see [`BackgroundJobs`].
    pub fn background_jobs(&self) -> &Arc<BackgroundJobs> {
        &self.background_jobs
    }

    /// Warm the audit sequence counter: scan `auth_audit` for the maximum
    /// big-endian `u64` key so newly allocated audit records never collide
    /// with (or rewind past) a durable record.
    fn load_last_audit_seq(auth_audit: &Keyspace) -> u64 {
        let mut max_seq = 0u64;
        for guard in auth_audit.iter() {
            let (key, _) = match guard.into_inner() {
                Ok(pair) => pair,
                Err(_) => continue,
            };
            if key.len() != 8 {
                continue;
            }
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(&key);
            max_seq = max_seq.max(u64::from_be_bytes(bytes));
        }
        max_seq
    }

    /// Collect `(user_id → username)` pairs from the reverse index and
    /// project them through [`principal64`], failing `open()` closed on a
    /// zero projection or collision (see [`project_user_ids_to_principal64`]).
    fn collect_principal64_entries(
        user_id_index: &Keyspace,
    ) -> std::result::Result<Vec<(u64, String)>, fjall::Error> {
        let mut entries: Vec<([u8; 16], String)> = Vec::new();
        for guard in user_id_index.iter() {
            let (k, v) = match guard.into_inner() {
                Ok(pair) => pair,
                Err(_) => continue,
            };
            if k.len() != 16 {
                continue;
            }
            let mut id = [0u8; 16];
            id.copy_from_slice(&k);
            let username = String::from_utf8_lossy(v.as_ref()).into_owned();
            entries.push((id, username));
        }
        project_user_ids_to_principal64(entries).map_err(|msg| {
            fjall::Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, msg))
        })
    }

    /// Single-pass boot step: for every persisted user, (a) re-encode the
    /// legacy `"superuser"` role string into the `superuser` flag if still
    /// present (idempotent), (b) warm `tickets_cache`, (c) count superusers.
    /// Migrated blobs land in one atomic batch + fsync.
    fn migrate_roles_and_warm(
        db: &Database,
        users: &Keyspace,
        tickets_cache: &SccHashMap<[u8; 16], AtomicU64, THasher>,
    ) -> std::result::Result<u64, fjall::Error> {
        let mut migrate_batch = db.batch();
        let mut migrations = 0u32;
        let mut superuser_count = 0u64;

        for guard in users.iter() {
            let (username_bytes, blob) = match guard.into_inner() {
                Ok(pair) => pair,
                Err(_) => continue,
            };
            let mut user: PersistedUser = match strict_decode_user(blob.as_ref()) {
                Ok(u) => u,
                Err(_) => continue,
            };

            // Migrate the legacy "superuser" role string → flag. Idempotent:
            // an already-migrated record has no "superuser" string, so this
            // `any` check is false on the second boot.
            if user.roles.iter().any(|r| r == "superuser") {
                user.roles.retain(|r| r != "superuser");
                user.superuser = true;
                let new_bytes = rmp_serde::to_vec_named(&user).map_err(|e| {
                    fjall::Error::Io(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("rmp encode (superuser migration): {e}"),
                    ))
                })?;
                migrate_batch.insert(users, username_bytes.as_ref(), new_bytes.as_slice());
                migrations += 1;
            }

            if let Some(id) = user.user_id_array() {
                let _ =
                    tickets_cache.insert_sync(id, AtomicU64::new(user.tickets_invalid_before_ns));
            }
            if user.superuser {
                superuser_count += 1;
            }
        }

        if migrations > 0 {
            migrate_batch.commit()?;
            // Spec §3.5 / §6.2: fsync the re-encoding before returning.
            db.persist(PersistMode::SyncAll)?;
        }

        Ok(superuser_count)
    }

    /// `tickets_invalid_before_ns` lookup keyed by `user_id` — used by the
    /// connection orchestration layer's `dispatch_request_view` validity
    /// check (spec §7.5: bumped sessions die on the next request).
    ///
    /// `0` is returned both when the user is unknown AND when the field has
    /// never been bumped — both are treated as "no invalidation" by the
    /// caller, so a fail-open default is safe for THIS hot path. Resume
    /// (`UserStateLookup`) must instead use [`Self::state_by_user_id`] to
    /// distinguish "unknown" from "known-but-zero".
    pub fn tickets_invalid_before_ns_by_user_id(&self, user_id: &[u8; 16]) -> u64 {
        // O(1) cache read — no fjall gets, no msgpack decode.
        //
        // The cache is warmed with ALL users at startup and updated on every
        // insert + every read_modify_write + evicted on remove, so a miss
        // means "unknown user". Returning 0 matches the prior fail-open
        // behaviour for unknown users (0 = no invalidation).
        self.tickets_cache
            .read_sync(user_id, |_, v| v.load(Ordering::Relaxed))
            .unwrap_or(0)
    }

    /// Read the cached ticket invalidation floor, distinguishing unknown users from zero.
    pub fn floor_if_present(&self, user_id: &[u8; 16]) -> Option<u64> {
        self.tickets_cache
            .read_sync(user_id, |_, value| value.load(Ordering::Relaxed))
    }

    /// Roles live alongside the SCRAM record but are NOT part of
    /// [`UserRecord`] (shamir-connect's snapshot type is SCRAM-only).
    /// Session-creation code looks them up here.
    ///
    /// **Transitional compat (task #556 → #557):** boot-time normalization
    /// migrates the legacy `"superuser"` role *string* into the dedicated
    /// `superuser: bool` flag and removes the string from the persisted
    /// blob. But `SessionPermissions::from_roles` (in `shamir-connect`)
    /// still derives `is_superuser` by scanning the role *strings* — that
    /// wiring is task #557's scope. Until #557 lands, this method
    /// synthesises the `"superuser"` string back into the returned list
    /// when the flag is set, so the session layer sees the effective role
    /// set without any change on its side. This is purely additive: if
    /// the string is already present (e.g. set via `update_roles` before
    /// normalization runs), it is not duplicated.
    pub fn lookup_roles(&self, username: &str) -> Result<Option<Vec<String>>> {
        let blob = match self.read_blob(username)? {
            Some(b) => b,
            None => return Ok(None),
        };
        let user: PersistedUser = strict_decode_user(&blob)
            .map_err(|e| Error::Encoding(format!("user_dir: decode PersistedUser: {e}")))?;
        let mut roles = user.roles;
        if user.superuser && !roles.iter().any(|r| r == "superuser") {
            roles.push("superuser".to_string());
        }
        Ok(Some(roles))
    }

    fn read_blob(&self, username: &str) -> Result<Option<Vec<u8>>> {
        let entry = self
            .users
            .get(username.as_bytes())
            .map_err(|e| Error::Encoding(format!("user_dir keyspace.get: {e}")))?;
        Ok(entry.map(|slice| slice.as_ref().to_vec()))
    }

    /// Resolve only the stored identity fields needed to verify an offline
    /// logical-import account. Unlike `lookup_by_name`, this includes disabled
    /// users; unlike `list_all`, it reads only the requested stored name.
    /// Authentication continues to use `lookup_by_name` unchanged.
    pub fn stored_identity_by_name(&self, username: &str) -> Result<Option<StoredUserIdentity>> {
        let blob = self.read_blob(username)?;
        let Some(blob) = blob else { return Ok(None) };
        let user: PersistedUser = strict_decode_user(&blob).map_err(|error| {
            Error::Encoding(format!("user_dir: decode stored identity: {error}"))
        })?;
        let user_id = user
            .user_id_array()
            .ok_or_else(|| Error::Encoding("user_dir: malformed stored user id".into()))?;
        if self.read_username_by_user_id(&user_id).as_deref() != Some(username) {
            return Err(Error::Encoding(
                "user_dir: stored identity disagrees with user id index".into(),
            ));
        }
        Ok(Some(StoredUserIdentity {
            username: username.to_owned(),
            user_id,
            disabled: user.disabled,
            password_login_disabled: user.password_login_disabled,
            password_chosen: user.password_chosen,
        }))
    }

    /// Reverse-index read: `user_id` → `username` via `USER_ID_INDEX_KEYSPACE`.
    /// Distinct from the [`UserDirectory::user_id`] forward lookup
    /// (username→user_id via decoding the user's OWN blob); this reads the
    /// `user_id_index` keyspace directly. Returns `None` if the `user_id` is
    /// not found (unknown/removed account).
    fn read_username_by_user_id(&self, user_id: &[u8; 16]) -> Option<String> {
        let entry = self.user_id_index.get(user_id).ok().flatten()?;
        let username = String::from_utf8(entry.as_ref().to_vec()).ok()?;
        Some(username)
    }

    /// One-lookup snapshot of a user's authoritative state, keyed by
    /// `user_id` — built for task #558's Ticket-v2 resume rewrite (resume
    /// re-verifies against the directory instead of trusting a stale ticket
    /// snapshot). Returns `None` if the `user_id` is not found
    /// (unknown/removed account) — this `None` is what closes the resume
    /// fail-open bug (an unknown user used to resolve to `Some(0)`).
    pub fn state_by_user_id(&self, user_id: &[u8; 16]) -> Option<UserDirectoryState> {
        let username = self.read_username_by_user_id(user_id)?;
        let blob = self.read_blob(&username).ok().flatten()?;
        let user: PersistedUser = strict_decode_user(&blob).ok()?;
        // The stored identity must agree with the index key it was reached
        // through; a disagreeing record is refused, never resolved.
        if user.user_id_array()? != *user_id {
            return None;
        }
        Some(UserDirectoryState {
            username,
            roles: user.roles,
            superuser: user.superuser,
            replicator: user.replicator,
            database: user.database,
            tickets_invalid_before_ns: user.tickets_invalid_before_ns,
            user_id: *user_id,
            credential_epoch: user.credential_epoch,
            password_login_disabled: user.password_login_disabled,
            credentials_quarantined: user.credentials_quarantined,
            disabled: user.disabled,
        })
    }

    fn fresh_user_id() -> Result<[u8; 16]> {
        Ok(shamir_connect::common::crypto::try_random_array::<16>()?)
    }

    /// Mint a `user_id` whose 63-bit [`principal64`] projection is non-zero
    /// (zero is reserved for `OWNER_SYSTEM`/`Actor::System`) and not already
    /// taken by an existing account. The full 128-bit `user_id` is
    /// cryptographically unique on its own, but the 63-bit PROJECTION is
    /// birthday-bound across many accounts, so the collision probe runs on
    /// the projection.
    ///
    /// Called under `write_lock` (by `insert`) so the contains_key probe and
    /// the subsequent batch commit cannot race a concurrent insert.
    fn mint_unique_user_id(&self) -> Result<[u8; 16]> {
        // 2^-63-per-attempt event; generous headroom, not expected to loop.
        const MAX_ATTEMPTS: u32 = 16;
        for _ in 0..MAX_ATTEMPTS {
            let user_id = Self::fresh_user_id()?;
            let projected = principal64(user_id);
            if projected == 0 {
                continue; // reserved for OWNER_SYSTEM/Actor::System — re-mint
            }
            let key = projected.to_be_bytes();
            let taken = self
                .principal64_index
                .contains_key(&key[..])
                .map_err(|e| Error::Encoding(format!("fjall: contains_key: {e}")))?;
            if !taken {
                return Ok(user_id);
            }
        }
        Err(Error::Encoding(
            "principal64 mint: exhausted retry budget (this should be \
             cryptographically near-impossible — investigate RNG health)"
                .to_string(),
        ))
    }

    /// Update the in-memory cache after a successful durable write.
    ///
    /// - If the entry exists (warm path), the `AtomicU64` is updated in
    ///   place — no allocation, no lock contention.
    /// - If absent (should only happen for a brand-new insert), a new
    ///   `AtomicU64` is inserted.
    ///
    /// This is called under `write_lock`, so only one writer per process
    /// mutates the cache at a time; concurrent readers use `Relaxed` loads
    /// which is safe because the `AtomicU64` is the only mutable state.
    fn update_cache(&self, user_id: &[u8; 16], tickets_invalid_before_ns: u64) {
        if let Some(v) = self.tickets_cache.get_sync(user_id) {
            v.store(tickets_invalid_before_ns, Ordering::Relaxed);
        } else {
            // Insert returns false if the key was already present (race with
            // another writer), but under write_lock only one writer mutates
            // the cache at a time, so this branch always succeeds for a
            // genuinely new user_id.
            let _ = self
                .tickets_cache
                .insert_sync(*user_id, AtomicU64::new(tickets_invalid_before_ns));
        }
    }

    /// Read-modify-write helper. Serialises through `write_lock` so two
    /// concurrent calls for the same user cannot lose an update; persists
    /// (fsync) before returning when a write was made.
    fn read_modify_write<F>(&self, username: &str, mutate: F) -> Result<bool>
    where
        F: FnOnce(&mut PersistedUser) -> bool,
    {
        let mut fence = self.fence_after_write();
        let _guard = self.write_lock.lock();

        let prior = self
            .users
            .get(username.as_bytes())
            .map_err(|e| Error::Encoding(format!("fjall: get: {e}")))?;
        let blob: Vec<u8> = match prior {
            Some(v) => v.as_ref().to_vec(),
            None => return Err(Error::UserNotFound),
        };
        let mut user: PersistedUser =
            strict_decode_user(&blob).map_err(|e| Error::Encoding(format!("rmp decode: {e}")))?;

        let old_epoch = user.credential_epoch;
        let changed = mutate(&mut user);
        if !changed {
            return Ok(false);
        }
        if let Some(id) = user.user_id_array() {
            fence.account(id);
        }

        let mut batch = self.db.batch();
        self.stage_account(&mut batch, username, &user, old_epoch)?;
        // Spec §3.5 / §6.2: fsync before returning.
        self.commit_batch(batch)?;

        // Update the in-memory cache so the new tickets_invalid_before_ns is
        // visible on the very next hot-path lookup. This covers ALL
        // read_modify_write callers (update_roles + bump_tickets_invalid +
        // any future write) in one place.
        if let Some(id) = user.user_id_array() {
            self.update_cache(&id, user.tickets_invalid_before_ns);
        }
        Ok(true)
    }

    /// Resolve a principal by its `principal64` projection key, mirroring
    /// [`Self::state_by_user_id`]'s shape/error conventions but keyed by
    /// the projection via the `principal64_to_name_v1` keyspace (built in
    /// #556 specifically for this consumer). Returns `None` for an
    /// unknown/removed projection.
    pub fn resolve_by_principal64(&self, principal64_key: u64) -> Option<UserDirectoryState> {
        let key = principal64_key.to_be_bytes();
        let entry = self.principal64_index.get(&key[..]).ok().flatten()?;
        let username = String::from_utf8(entry.as_ref().to_vec()).ok()?;
        let blob = self.read_blob(&username).ok().flatten()?;
        let user: PersistedUser = strict_decode_user(&blob).ok()?;
        let user_id = user.user_id_array()?;
        // The projection key must be the projection of the stored identity.
        if principal64(user_id) != principal64_key {
            return None;
        }
        Some(UserDirectoryState {
            username,
            roles: user.roles,
            superuser: user.superuser,
            replicator: user.replicator,
            database: user.database,
            tickets_invalid_before_ns: user.tickets_invalid_before_ns,
            user_id,
            credential_epoch: user.credential_epoch,
            password_login_disabled: user.password_login_disabled,
            credentials_quarantined: user.credentials_quarantined,
            disabled: user.disabled,
        })
    }

    /// One-shot full-directory scan: iterate `users_v1` once, decoding
    /// every `PersistedUser` into a `(principal64, UserDirectoryState)`
    /// pair. O(N) — acceptable, this mirrors `access_tree`/`List`'s
    /// existing cost model. Backs `PrincipalResolver::list`.
    pub fn list_all(&self) -> Result<Vec<(u64, UserDirectoryState)>> {
        let mut out = Vec::new();
        for guard in self.users.iter() {
            let (username_bytes, blob) = match guard.into_inner() {
                Ok(pair) => pair,
                Err(_) => continue,
            };
            let user: PersistedUser = match strict_decode_user(blob.as_ref()) {
                Ok(u) => u,
                Err(_) => continue,
            };
            let username = String::from_utf8_lossy(username_bytes.as_ref()).into_owned();
            let Some(uid) = user.user_id_array() else {
                continue;
            };
            let projected = principal64(uid);
            out.push((
                projected,
                UserDirectoryState {
                    username,
                    roles: user.roles,
                    superuser: user.superuser,
                    replicator: user.replicator,
                    database: user.database,
                    tickets_invalid_before_ns: user.tickets_invalid_before_ns,
                    user_id: uid,
                    credential_epoch: user.credential_epoch,
                    password_login_disabled: user.password_login_disabled,
                    credentials_quarantined: user.credentials_quarantined,
                    disabled: user.disabled,
                },
            ));
        }
        Ok(out)
    }

    /// Atomically add a role string to a user's role list (no-op if already
    /// present). Mirrors `set_superuser`'s bespoke-method precedent: the
    /// whole read-modify-write runs under `write_lock` so two concurrent
    /// grants to the same user cannot lose an update (the adapter-side
    /// read-then-write alternative would have a TOCTOU gap). Rejects the
    /// reserved `"superuser"` string (use `set_superuser` for the flag) and
    /// bumps `tickets_invalid_before_ns` on a real change (spec §12.6).
    pub fn grant_role(&self, username: &str, role: &str, now_ns: u64) -> Result<bool> {
        if role == "superuser" {
            return Err(Error::InvalidInput(
                "\"superuser\" is a reserved role name — use SetSuperuser to grant/revoke superuser status",
            ));
        }
        self.read_modify_write(username, |user| {
            if user.roles.iter().any(|r| r == role) {
                return false;
            }
            user.roles.push(role.to_string());
            user.credential_epoch = user.credential_epoch.saturating_add(1);
            if now_ns > user.tickets_invalid_before_ns {
                user.tickets_invalid_before_ns = now_ns;
            }
            true
        })
    }

    /// Atomically remove a role string from a user's role list (no-op if
    /// absent). See [`Self::grant_role`] for the atomicity rationale.
    pub fn revoke_role(&self, username: &str, role: &str, now_ns: u64) -> Result<bool> {
        self.read_modify_write(username, |user| {
            let before = user.roles.len();
            user.roles.retain(|r| r != role);
            let changed = user.roles.len() != before;
            if changed {
                user.credential_epoch = user.credential_epoch.saturating_add(1);
            }
            if changed && now_ns > user.tickets_invalid_before_ns {
                user.tickets_invalid_before_ns = now_ns;
            }
            changed
        })
    }

    /// Bump `tickets_invalid_before_ns` to `now_ns` for EVERY user in the
    /// directory (if `now_ns` is newer than their current value) — used
    /// after a restore so no resumption ticket issued before the restore
    /// point can still resume against the restored state. Mirrors
    /// [`Self::set_superuser`]'s single-user bump pattern (read-modify-write,
    /// `SyncAll`, cache update), just looped over every user via the same
    /// full-scan [`Self::list_all`] uses.
    ///
    /// Unlike the per-request read-modify-write helpers, this batches the
    /// fsync into ONE `db.persist(PersistMode::SyncAll)` after the whole
    /// loop rather than per-user — this runs offline over potentially many
    /// users, not on a live request path, so per-user fsync would be pure
    /// waste.
    ///
    /// Returns the number of users actually bumped (`0` = fresh/empty
    /// directory or every user was already past `now_ns` — both fine, not
    /// an error).
    pub fn invalidate_all_tickets(&self, now_ns: u64) -> Result<usize> {
        let mut fence = self.fence_after_write();
        let _guard = self.write_lock.lock();

        let all = self.list_all()?;
        let mut batch = self.db.batch();
        let mut bumped = 0usize;
        let mut cache_updates: Vec<([u8; 16], u64)> = Vec::new();

        for (_projected, state) in &all {
            if now_ns <= state.tickets_invalid_before_ns {
                continue; // already past now_ns — no-op for this user
            }
            let blob = match self.read_blob(&state.username)? {
                Some(b) => b,
                None => continue, // raced away between list_all and here
            };
            let mut user: PersistedUser = strict_decode_user(&blob)
                .map_err(|e| Error::Encoding(format!("rmp decode: {e}")))?;
            user.tickets_invalid_before_ns = now_ns;

            let new_bytes = rmp_serde::to_vec_named(&user)
                .map_err(|e| Error::Encoding(format!("rmp encode: {e}")))?;
            batch.insert(&self.users, state.username.as_bytes(), new_bytes.as_slice());
            cache_updates.push((state.user_id, now_ns));
            fence.account(state.user_id);
            bumped += 1;
        }

        if bumped > 0 {
            batch
                .commit()
                .map_err(|e| Error::Encoding(format!("fjall: batch commit: {e}")))?;
            // Spec §3.5 / §6.2: fsync once for the whole batch, not per-user.
            self.db
                .persist(PersistMode::SyncAll)
                .map_err(|e| Error::Encoding(format!("fjall: persist: {e}")))?;

            for (user_id, tib) in cache_updates {
                self.update_cache(&user_id, tib);
            }
        }

        Ok(bumped)
    }
}

// ----------------------------------------------------------------------------
// UserDirectory impl
// ----------------------------------------------------------------------------

impl UserDirectory for FjallUserDirectory {
    fn lookup_by_name(&self, username: &str) -> Option<UserRecord> {
        let blob = self.read_blob(username).ok().flatten()?;
        let user: PersistedUser = strict_decode_user(&blob).ok()?;
        // Disabled imported identities, accounts with password login
        // explicitly disabled, and accounts whose credentials are
        // quarantined after a restore refuse authentication with EXACTLY
        // the unknown-user surface: `None` here collapses the login BEGIN
        // snapshot into the fake-verifier path and makes login-finish (and
        // replication-handshake) proof verification fail the same way an
        // unknown username fails. Ownership/ACL/principal-resolution lookups
        // do NOT go through this method (they use `user_id`,
        // `state_by_user_id`, `resolve_by_principal64`, `list_all`), so an
        // imported identity stays resolvable for ownership mapping.
        if user.disabled || user.password_login_disabled || user.credentials_quarantined {
            return None;
        }
        user.to_record()
    }

    fn insert(&self, username: String, record: UserRecord) -> Result<[u8; 16]> {
        let _guard = self.write_lock.lock();

        let exists = self
            .users
            .contains_key(username.as_bytes())
            .map_err(|e| Error::Encoding(format!("fjall: contains_key: {e}")))?;
        if exists {
            return Err(Error::InvalidInput("username exists"));
        }

        // Mint a user_id whose 63-bit principal64 projection is non-zero and
        // not already taken. Under write_lock so the uniqueness probe and the
        // batch commit below cannot race a concurrent insert.
        let user_id = self.mint_unique_user_id()?;
        let projected = principal64(user_id);
        let pkey = projected.to_be_bytes();

        // Roles are NOT supplied through this trait method (shamir-connect
        // doesn't model them in `UserRecord`). New entries start with an
        // empty role set and `superuser = false`; callers that need roles
        // invoke `update_roles` immediately after `insert`. (Creating a NEW
        // superuser via the field is task #557's `SetSuperuser`/bootstrap
        // wiring — NOT this task.) This matches the in-memory reference impl
        // semantics.
        let persisted = PersistedUser::from_record(user_id, &record, Vec::new(), false, None);
        let bytes = rmp_serde::to_vec_named(&persisted)
            .map_err(|e| Error::Encoding(format!("rmp encode: {e}")))?;

        // Atomic cross-keyspace write via fjall batch: all three indices land
        // together or not at all.
        let mut batch = self.db.batch();
        batch.insert(&self.users, username.as_bytes(), bytes.as_slice());
        batch.insert(&self.user_id_index, &user_id[..], username.as_bytes());
        batch.insert(&self.principal64_index, &pkey[..], username.as_bytes());
        batch
            .commit()
            .map_err(|e| Error::Encoding(format!("fjall: batch commit: {e}")))?;

        // Spec §3.5 / §6.2: fsync before returning.
        self.db
            .persist(PersistMode::SyncAll)
            .map_err(|e| Error::Encoding(format!("fjall: persist: {e}")))?;

        // Populate the cache so the hot-path lookup sees this user immediately.
        // New users start at tickets_invalid_before_ns = 0 (no invalidation).
        self.update_cache(&user_id, persisted.tickets_invalid_before_ns);

        Ok(user_id)
    }

    fn update_roles(&self, username: &str, roles: Vec<String>, now_ns: u64) -> Result<bool> {
        // Task #557: reserve the literal `"superuser"` string at this single
        // write boundary — every role-writing caller (create_scram_user's
        // `update_roles`, the future GrantRole port, etc.) goes through
        // here, so this one check closes the reservation for all of them.
        // Superuser status is granted/revoked ONLY via `SetSuperuser` /
        // `set_superuser`, which mutates the dedicated `superuser: bool`
        // flag in the same critical section as `superuser_count`.
        if roles.iter().any(|r| r == "superuser") {
            return Err(Error::InvalidInput(
                "\"superuser\" is a reserved role name — use SetSuperuser to grant/revoke superuser status",
            ));
        }
        // Task #621: reserve "replicator" at the same write boundary,
        // mirroring the "superuser" reservation above — the replication
        // capability is granted/revoked ONLY via `SetReplicator` /
        // `set_replicator`, which mutates the dedicated `replicator: bool`
        // flag.
        if roles.iter().any(|r| r == "replicator") {
            return Err(Error::InvalidInput(
                "\"replicator\" is a reserved role name — use SetReplicator to grant/revoke replication access",
            ));
        }
        self.read_modify_write(username, |user| {
            let roles_changed = user.roles != roles;
            // Spec §12.6: changing roles must bump `tickets_invalid_before_ns`
            // so existing sessions can no longer use the stale permission cache.
            let ts_changed = now_ns > user.tickets_invalid_before_ns;

            if !roles_changed && !ts_changed {
                return false;
            }
            if roles_changed {
                user.roles = roles;
                user.credential_epoch = user.credential_epoch.saturating_add(1);
            }
            if ts_changed {
                user.tickets_invalid_before_ns = now_ns;
            }
            true
        })
    }

    fn bump_tickets_invalid(&self, username: &str, now_ns: u64) -> Result<bool> {
        self.read_modify_write(username, |user| {
            // Monotonic — never go backwards.
            if now_ns <= user.tickets_invalid_before_ns {
                return false;
            }
            user.tickets_invalid_before_ns = now_ns;
            true
        })
    }

    fn user_id(&self, username: &str) -> Option<[u8; 16]> {
        let blob = self.read_blob(username).ok().flatten()?;
        let user: PersistedUser = strict_decode_user(&blob).ok()?;
        user.user_id_array()
    }

    fn update_credentials(
        &self,
        username: &str,
        new: ChangePwApply,
        active_keys: ActiveKeys,
        now_ns: u64,
    ) -> Result<bool> {
        self.commit_password_change(username, new, active_keys, false, now_ns)?;
        Ok(true)
    }
}

#[cfg(test)]
mod hostile_updates;
