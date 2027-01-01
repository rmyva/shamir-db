//! Admin-mutation inherent methods on
//! [`FjallUserDirectory`](super::FjallUserDirectory): user creation
//! (`insert_with_roles`, `insert_with_scope`, `insert_superuser`,
//! `insert_disabled_import`), removal (`remove`), and privilege changes
//! (`set_superuser`, `set_replicator`). Split out of `directory.rs` to stay
//! under the 1000-line layout cap; declared as a child module of `directory` so
//! it can see the type's private fields, mirroring the
//! `table_manager/operations` split pattern.

use std::sync::atomic::Ordering;

use fjall::PersistMode;
use shamir_connect::common::error::{Error, Result};

use shamir_connect::server::user_record::UserRecord;

use super::super::record::{strict_decode_user, PersistedUser};
use super::is_login_form_name;
use super::FjallUserDirectory;
use shamir_types::access::principal64;

pub(super) mod reserved_roles;
use reserved_roles::refuse_reserved_roles;

/// The refusal of a name that an account has already.
const NAME_TAKEN: &str = "username exists";

/// Whether `error` refused a new account because its name is taken.
pub fn is_name_taken(error: &Error) -> bool {
    matches!(error, Error::InvalidInput(NAME_TAKEN))
}

impl FjallUserDirectory {
    /// Permanently delete a user account: all three keyspaces, atomically.
    ///
    /// Does NOT evict live sessions itself — `FjallUserDirectory` has no
    /// handle to a `SessionStore`. Per the existing pattern in
    /// `crates/net/shamir-connect/src/server/admin.rs` (`snapshot_by_user` then
    /// kill, already used by the role-update/credential-change paths), the
    /// CALLER is responsible for snapshotting and killing live sessions for
    /// this `user_id` after a successful `remove()` — this is out of this
    /// task's scope (the wire-level `DropUser` handler wiring is task #559's
    /// job).
    ///
    /// Refuses to remove the last superuser. It also refuses the last
    /// login-form superuser if legacy unloginable superusers remain.
    /// Returns `Ok(false)` for an already-absent username and `Ok(true)` if
    /// removed. Refuses with `Error::Encoding` when the stored ID's index is
    /// under another username (task #2193).
    pub fn remove(&self, username: &str) -> Result<bool> {
        let mut fence = self.fence_after_write();
        let _guard = self.write_lock.lock();

        let blob = match self.read_blob(username)? {
            Some(b) => b,
            None => {
                self.persist_sync()?;
                return Ok(false); // already absent — idempotent no-op
            }
        };
        let user: PersistedUser =
            strict_decode_user(&blob).map_err(|e| Error::Encoding(format!("rmp decode: {e}")))?;
        let user_id = user
            .user_id_array()
            .ok_or_else(|| Error::Encoding("corrupt user_id in persisted record".to_string()))?;

        // Stale-index integrity guard (task #2193): refuse before any
        // write when the decoded id and `username` disagree, or the
        // username is indexed under a different key.
        match self
            .user_id_index
            .get(&user_id[..])
            .map_err(|e| Error::Encoding(format!("user_id_index get: {e}")))?
        {
            // Fast path: indexed and consistent (raw byte compare).
            Some(indexed) if indexed.as_ref() == username.as_bytes() => {}
            Some(_) => {
                return Err(Error::Encoding(
                    "remove: stored user_id is indexed under a different username".to_string(),
                ));
            }
            // Absent decoded-id lookup does NOT prove no stale entry: the
            // username may still be indexed under a different key. Scan
            // values; iteration errors are a refusal-grade failure, not
            // "absent".
            None => {
                if self.username_indexed(username)? {
                    return Err(Error::Encoding(
                        "remove: username is indexed under a different user_id".to_string(),
                    ));
                }
            }
        }

        if user.superuser
            && (self.superuser_count.load(Ordering::Relaxed) <= 1
                || (is_login_form_name(username)
                    && self.login_form_superuser_count.load(Ordering::Relaxed) <= 1))
        {
            return Err(Error::InvalidInput(
                "cannot remove the last remaining superuser account",
            ));
        }

        let projected = principal64(user_id);
        let pkey = projected.to_be_bytes();

        fence.account(user_id);
        let mut batch = self.db.batch();
        batch.remove(&self.users, username.as_bytes());
        batch.remove(&self.user_id_index, &user_id[..]);
        batch.remove(&self.principal64_index, &pkey[..]);
        self.commit_unsynced(batch)?;

        // The batch is now visible, even if the durability barrier fails.
        // Keep the in-memory cache aligned with the committed keyspaces.
        let _ = self.tickets_cache.remove_sync(&user_id);
        if user.superuser {
            self.superuser_count.fetch_sub(1, Ordering::Relaxed);
            if is_login_form_name(username) {
                self.login_form_superuser_count
                    .fetch_sub(1, Ordering::Relaxed);
            }
        }

        // Spec §3.5 / §6.2: fsync before returning.
        self.persist_sync()?;
        Ok(true)
    }

    /// Fallible scan of `user_id_index` VALUES: is `username` indexed
    /// under any user id (any key)? Read/iteration errors propagate as
    /// `Error::Encoding` instead of masquerading as "not indexed".
    fn username_indexed(&self, username: &str) -> Result<bool> {
        for guard in self.user_id_index.iter() {
            let (_, value) = guard
                .into_inner()
                .map_err(|e| Error::Encoding(format!("user_id_index iteration: {e}")))?;
            if value.as_ref() == username.as_bytes() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Grant or revoke superuser status (task #557). No-op calls flush before
    /// returning; changed calls bump session validity, update cache and counters
    /// after commit, then flush. The last total and login-form superusers stay.
    pub fn set_superuser(&self, username: &str, on: bool, now_ns: u64) -> Result<bool> {
        let mut fence = self.fence_after_write();
        let _guard = self.write_lock.lock();

        let blob = match self.read_blob(username)? {
            Some(b) => b,
            None => return Err(Error::UserNotFound),
        };
        let mut user: PersistedUser =
            strict_decode_user(&blob).map_err(|e| Error::Encoding(format!("rmp decode: {e}")))?;

        if user.superuser == on {
            self.persist_sync()?;
            return Ok(false); // already at the requested state — no-op
        }
        // Both guards matter: preserve the sole superuser overall, and do
        // not let an unloginable legacy name mask loss of the last login-form
        // superuser.
        if user.superuser
            && !on
            && (self.superuser_count.load(Ordering::Relaxed) <= 1
                || (is_login_form_name(username)
                    && self.login_form_superuser_count.load(Ordering::Relaxed) <= 1))
        {
            return Err(Error::InvalidInput(
                "cannot revoke superuser status from the last remaining superuser account",
            ));
        }

        user.superuser = on;
        let old_epoch = user.credential_epoch;
        user.credential_epoch = old_epoch.saturating_add(1);
        // Spec §12.6: privilege change must invalidate existing sessions.
        if now_ns > user.tickets_invalid_before_ns {
            user.tickets_invalid_before_ns = now_ns;
        }
        if let Some(id) = user.user_id_array() {
            fence.account(id);
        }
        let mut batch = self.db.batch();
        self.stage_account(&mut batch, username, &user, old_epoch)?;
        self.commit_unsynced(batch)?;

        // The committed state is visible even when the subsequent fsync fails;
        // update its cache and counters before returning that durability error.
        if let Some(id) = user.user_id_array() {
            self.update_cache(&id, user.tickets_invalid_before_ns);
        }
        if on {
            self.superuser_count.fetch_add(1, Ordering::Relaxed);
            if is_login_form_name(username) {
                self.login_form_superuser_count
                    .fetch_add(1, Ordering::Relaxed);
            }
        } else {
            self.superuser_count.fetch_sub(1, Ordering::Relaxed);
            if is_login_form_name(username) {
                self.login_form_superuser_count
                    .fetch_sub(1, Ordering::Relaxed);
            }
        }
        self.persist_sync()?;
        Ok(true)
    }

    /// Grant or revoke replication-API access (task #621). No-op calls flush;
    /// changed calls update cache after commit and then flush. No minimum
    /// replicator count is required.
    pub fn set_replicator(&self, username: &str, on: bool, now_ns: u64) -> Result<bool> {
        let mut fence = self.fence_after_write();
        let _guard = self.write_lock.lock();

        let blob = match self.read_blob(username)? {
            Some(b) => b,
            None => return Err(Error::UserNotFound),
        };
        let mut user: PersistedUser =
            strict_decode_user(&blob).map_err(|e| Error::Encoding(format!("rmp decode: {e}")))?;

        if user.replicator == on {
            self.persist_sync()?;
            return Ok(false); // already at the requested state — no-op
        }

        user.replicator = on;
        let old_epoch = user.credential_epoch;
        user.credential_epoch = old_epoch.saturating_add(1);
        // Spec §12.6-style: privilege change must invalidate existing sessions.
        if now_ns > user.tickets_invalid_before_ns {
            user.tickets_invalid_before_ns = now_ns;
        }
        if let Some(id) = user.user_id_array() {
            fence.account(id);
        }
        let mut batch = self.db.batch();
        self.stage_account(&mut batch, username, &user, old_epoch)?;
        self.commit_unsynced(batch)?;

        if let Some(id) = user.user_id_array() {
            self.update_cache(&id, user.tickets_invalid_before_ns);
        }
        self.persist_sync()?;
        Ok(true)
    }

    /// Replace only the SCRAM verifier: neither the credential epoch nor the
    /// ticket floor moves, so the session that just authenticated with the old
    /// verifier stays valid. For the one-time bootstrap token; a password
    /// change goes through `update_credentials`. A password the owner has
    /// chosen is never replaced (checked under the write lock), so a late
    /// token rotation cannot destroy it.
    pub fn replace_verifier(&self, username: &str, verifier: &UserRecord) -> Result<()> {
        self.read_modify_write(username, |user| {
            if user.password_chosen {
                return false;
            }
            user.set_verifier(verifier);
            true
        })
        .map(|_| ())
    }

    /// Whether the current password was chosen by the account's owner (a
    /// password change) or by an operator releasing a quarantine, as opposed
    /// to the one the account was created with.
    pub fn password_chosen(&self, username: &str) -> Result<bool> {
        let blob = self.read_blob(username)?.ok_or(Error::UserNotFound)?;
        let user: PersistedUser =
            strict_decode_user(&blob).map_err(|e| Error::Encoding(format!("rmp decode: {e}")))?;
        Ok(user.password_chosen)
    }

    /// Names of every superuser account, sorted.
    pub fn superuser_names(&self) -> Result<Vec<String>> {
        let mut names: Vec<String> = self
            .list_all()?
            .into_iter()
            .filter(|(_, state)| state.superuser)
            .map(|(_, state)| state.username)
            .collect();
        names.sort_unstable();
        Ok(names)
    }

    // ------------------------------------------------------------------
    // Task #559: directory methods backing the PrincipalResolver /
    // UserAdminPort seam. These live on `FjallUserDirectory` itself (not
    // just the adapter) so they share the directory's `write_lock`
    // serialisation and fjall atomicity guarantees — the adapter stays a
    // thin passthrough.
    // ------------------------------------------------------------------

    /// [`Self::insert_with_roles`] without roles.
    pub fn insert_with_scope(
        &self,
        username: String,
        record: UserRecord,
        database: Option<String>,
    ) -> Result<[u8; 16]> {
        self.insert_with_roles(username, record, Vec::new(), database)
    }

    /// Insert a fresh user with its `roles` and its `database` scope, neither
    /// of which `shamir-connect`'s SCRAM-only `UserRecord` can carry. All of
    /// it is one durable write: a refusal or a crash never leaves a user
    /// without its roles. A reserved name among the roles is refused first.
    /// After a storage error the user may be there, whole.
    pub fn insert_with_roles(
        &self,
        username: String,
        record: UserRecord,
        roles: Vec<String>,
        database: Option<String>,
    ) -> Result<[u8; 16]> {
        refuse_reserved_roles(&roles)?;
        self.insert_account(username, &record, roles, false, database)
    }

    /// Insert a fresh superuser: the account and its flag are one durable write.
    pub fn insert_superuser(&self, username: String, record: UserRecord) -> Result<[u8; 16]> {
        self.insert_account(username, &record, Vec::new(), true, None)
    }

    fn insert_account(
        &self,
        username: String,
        record: &UserRecord,
        roles: Vec<String>,
        superuser: bool,
        database: Option<String>,
    ) -> Result<[u8; 16]> {
        let _guard = self.write_lock.lock();

        let exists = self
            .users
            .contains_key(username.as_bytes())
            .map_err(|e| Error::Encoding(format!("fjall: contains_key: {e}")))?;
        if exists {
            return Err(Error::InvalidInput(NAME_TAKEN));
        }

        // Mint a user_id whose 63-bit principal64 projection is non-zero and
        // not already taken. Under write_lock so the uniqueness probe and the
        // batch commit below cannot race a concurrent insert.
        let user_id = self.mint_unique_user_id()?;
        let projected = principal64(user_id);
        let pkey = projected.to_be_bytes();

        let persisted = PersistedUser::from_record(user_id, record, roles, superuser, database);
        let bytes = rmp_serde::to_vec_named(&persisted)
            .map_err(|e| Error::Encoding(format!("rmp encode: {e}")))?;

        // Atomic cross-keyspace write via fjall batch: all three indices land
        // together or not at all.
        let mut batch = self.db.batch();
        batch.insert(&self.users, username.as_bytes(), bytes.as_slice());
        batch.insert(&self.user_id_index, &user_id[..], username.as_bytes());
        batch.insert(&self.principal64_index, &pkey[..], username.as_bytes());
        self.commit_unsynced(batch)?;

        // The user can be seen from here on, whatever the fsync says. New users
        // start at tickets_invalid_before_ns = 0 (no invalidation).
        self.update_cache(&user_id, persisted.tickets_invalid_before_ns);
        if superuser {
            self.superuser_count.fetch_add(1, Ordering::Relaxed);
            if is_login_form_name(&username) {
                self.login_form_superuser_count
                    .fetch_add(1, Ordering::Relaxed);
            }
        }

        // Spec §3.5 / §6.2: fsync before returning.
        self.persist_sync()?;
        Ok(user_id)
    }

    /// Insert a fresh DISABLED identity for the release-1 offline logical
    /// import. Mirrors [`Self::insert_with_scope`]'s id-minting and three-
    /// keyspace batch plumbing exactly, but the caller supplies NO
    /// credentials: `salt`/`stored_key`/`server_key` are filled from the OS
    /// CSPRNG (via [`PersistedUser::from_imported_disabled`] — nothing
    /// constant or guessable is stored, so no password can ever match) and
    /// the record is marked `disabled = true`, so every authentication path
    /// (which collapses on `lookup_by_name` returning `None`) refuses the
    /// account with the same generic failure as an unknown user. Returns the
    /// minted user id like `insert_with_scope` does.
    pub fn insert_disabled_import(
        &self,
        username: String,
        database: Option<String>,
    ) -> Result<[u8; 16]> {
        let _guard = self.write_lock.lock();

        let exists = self
            .users
            .contains_key(username.as_bytes())
            .map_err(|e| Error::Encoding(format!("fjall: contains_key: {e}")))?;
        if exists {
            return Err(Error::InvalidInput(NAME_TAKEN));
        }

        let user_id = self.mint_unique_user_id()?;
        let projected = principal64(user_id);
        let pkey = projected.to_be_bytes();

        let persisted = PersistedUser::from_imported_disabled(user_id, database)?;
        let bytes = rmp_serde::to_vec_named(&persisted)
            .map_err(|e| Error::Encoding(format!("rmp encode: {e}")))?;

        let mut batch = self.db.batch();
        batch.insert(&self.users, username.as_bytes(), bytes.as_slice());
        batch.insert(&self.user_id_index, &user_id[..], username.as_bytes());
        batch.insert(&self.principal64_index, &pkey[..], username.as_bytes());
        batch
            .commit()
            .map_err(|e| Error::Encoding(format!("fjall: batch commit: {e}")))?;

        self.db
            .persist(PersistMode::SyncAll)
            .map_err(|e| Error::Encoding(format!("fjall: persist: {e}")))?;

        self.update_cache(&user_id, persisted.tickets_invalid_before_ns);

        Ok(user_id)
    }
}

#[cfg(test)]
mod tests;
