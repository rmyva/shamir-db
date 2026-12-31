//! Commit of one changed account: the user blob and, in the SAME batch, its
//! key records. Plus the audit sequence and fsync shared by those writers.

use std::sync::atomic::Ordering;

use fjall::{OwnedWriteBatch, PersistMode};
use shamir_connect::common::error::{Error, Result};

use crate::auth_keys::record::{decode_auth_key, encode_auth_key, AuthKeyRecord};
use crate::user_directory::record::PersistedUser;

use super::FjallUserDirectory;

impl FjallUserDirectory {
    /// Stage `user`. When its epoch moved past `old_epoch`, the active keys
    /// of `old_epoch` move with it: an account change does not kill keys.
    pub(super) fn stage_account(
        &self,
        batch: &mut OwnedWriteBatch,
        username: &str,
        user: &PersistedUser,
        old_epoch: u64,
    ) -> Result<()> {
        let bytes = rmp_serde::to_vec_named(user)
            .map_err(|e| Error::Encoding(format!("rmp encode: {e}")))?;
        batch.insert(&self.users, username.as_bytes(), bytes.as_slice());
        if user.credential_epoch == old_epoch {
            return Ok(());
        }
        let Some(user_id) = user.user_id_array() else {
            return Ok(());
        };
        self.stage_active_keys(batch, &user_id, |key| {
            let current = key.credential_version == old_epoch;
            if current {
                key.credential_version = user.credential_epoch;
            }
            current
        })?;
        self.stage_revoked_history_trim(batch, &user_id, &[])?;
        Ok(())
    }

    /// Stage every active key of `user_id` as revoked at `now_ns`; returns how
    /// many.
    pub(super) fn stage_revoked_keys(
        &self,
        batch: &mut OwnedWriteBatch,
        user_id: &[u8; 16],
        now_ns: u64,
    ) -> Result<usize> {
        let mut newly_revoked_kids = Vec::new();
        let staged = self.stage_active_keys(batch, user_id, |key| {
            newly_revoked_kids.push(key.kid.clone());
            key.revoked_at_ns = Some(now_ns);
            true
        })?;
        let newly_revoked: Vec<(&str, u64)> = newly_revoked_kids
            .iter()
            .map(|kid| (kid.as_str(), now_ns))
            .collect();
        self.stage_revoked_history_trim(batch, user_id, &newly_revoked)?;
        Ok(staged)
    }

    /// Rewrite the active keys `change` accepts and count them. An undecodable
    /// record cannot authenticate, so it is left alone rather than blocking the
    /// change.
    fn stage_active_keys(
        &self,
        batch: &mut OwnedWriteBatch,
        user_id: &[u8; 16],
        mut change: impl FnMut(&mut AuthKeyRecord) -> bool,
    ) -> Result<usize> {
        let mut staged = 0usize;
        for guard in self.auth_keys.prefix(&user_id[..]) {
            let (key, value) = guard
                .into_inner()
                .map_err(|e| Error::Encoding(format!("auth keys: iteration: {e}")))?;
            let kid = key
                .as_ref()
                .get(user_id.len()..)
                .and_then(|kid| std::str::from_utf8(kid).ok());
            let Some(Ok(mut record)) = kid.map(|kid| decode_auth_key(kid, value.as_ref())) else {
                continue;
            };
            if !record.is_active() || !change(&mut record) {
                continue;
            }
            let bytes = encode_auth_key(&record)?;
            batch.insert(&self.auth_keys, key.as_ref(), bytes.as_slice());
            staged += 1;
        }
        Ok(staged)
    }

    /// Commit `batch` and fsync it.
    pub(super) fn commit_batch(&self, batch: OwnedWriteBatch) -> Result<()> {
        #[cfg(any(test, feature = "test-hooks"))]
        if self.commit_fault.load(Ordering::SeqCst) {
            return Err(Error::Encoding(
                "fjall: batch commit: injected fault".into(),
            ));
        }
        batch
            .commit()
            .map_err(|e| Error::Encoding(format!("fjall: batch commit: {e}")))?;
        self.persist_sync()
    }

    /// Fsync the journal.
    pub(super) fn persist_sync(&self) -> Result<()> {
        #[cfg(any(test, feature = "test-hooks"))]
        if self.persist_fault.load(Ordering::SeqCst) {
            return Err(Error::Encoding("fjall: persist: injected fault".into()));
        }
        self.db
            .persist(PersistMode::SyncAll)
            .map_err(|e| Error::Encoding(format!("fjall: persist: {e}")))
    }

    /// Make every later fsync of an account or key commit fail (tests).
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn inject_persist_fault(&self, on: bool) {
        self.persist_fault.store(on, Ordering::SeqCst);
    }

    /// Make every later account or key commit fail before it writes (tests).
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn inject_commit_fault(&self, on: bool) {
        self.commit_fault.store(on, Ordering::SeqCst);
    }

    /// Reserve the next audit sequence BEFORE the commit, so a failure after
    /// the commit never lets a later record overwrite this one.
    pub(super) fn next_audit_seq(&self) -> u64 {
        self.audit_seq
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1)
    }
}
