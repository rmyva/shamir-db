//! What a write to an account means for its live sessions: whether the
//! directory still admits one, and the hook that ends those it does not.

use std::sync::Arc;

use shamir_connect::server::family::snapshot::FamilyGenerationSnapshot;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;

use super::FjallUserDirectory;
use crate::user_directory::record::UserDirectoryState;

/// Ends live sessions when an account changes. The directory calls it with its
/// write lock released, on the thread that wrote.
pub trait SessionFence: Send + Sync {
    /// The account or its keys were written, or the write may have landed.
    fn account_written(&self, directory: &FjallUserDirectory, user_id: &[u8; 16]);
}

/// Calls the fence for the written accounts when dropped. Declare it before
/// the write lock guard, so that it runs after the lock is released.
pub(super) struct FenceNotice<'a> {
    directory: &'a FjallUserDirectory,
    accounts: Vec<[u8; 16]>,
}

impl FenceNotice<'_> {
    pub(super) fn account(&mut self, user_id: [u8; 16]) {
        self.accounts.push(user_id);
    }
}

impl Drop for FenceNotice<'_> {
    fn drop(&mut self) {
        self.directory.refresh_jack_accounts(&self.accounts);
        if let Some(fence) = self.directory.session_fence.load_full() {
            for user_id in &self.accounts {
                fence.account_written(self.directory, user_id);
            }
        }
    }
}

/// Refreshes one newly enrolled account in the Jack-key index after the write
/// lock is released. It deliberately has no session-fence behavior.
pub(super) struct IndexRefreshNotice<'a> {
    directory: &'a FjallUserDirectory,
    user_id: [u8; 16],
}

impl Drop for IndexRefreshNotice<'_> {
    fn drop(&mut self) {
        self.directory
            .refresh_jack_accounts(std::slice::from_ref(&self.user_id));
    }
}

impl UserDirectoryState {
    /// Whether the account still serves a session opened at `opened_at_ns`,
    /// leaving its credential aside.
    pub fn admits_session_opened_at(&self, opened_at_ns: u64) -> bool {
        let floor = self.tickets_invalid_before_ns;
        !self.disabled && !self.credentials_quarantined && (floor == 0 || opened_at_ns > floor)
    }
}

impl FjallUserDirectory {
    /// Prepare an index-only refresh for an attached index. Call under
    /// `write_lock`; the notice must be dropped after releasing that lock.
    pub(super) fn index_refresh_notice(&self, user_id: [u8; 16]) -> Option<IndexRefreshNotice<'_>> {
        self.jack_key_index.get()?;
        Some(IndexRefreshNotice {
            directory: self,
            user_id,
        })
    }

    /// Install the fence; a later one replaces it.
    pub fn install_session_fence(&self, fence: Box<dyn SessionFence>) {
        self.session_fence.store(Some(Arc::new(fence)));
    }

    /// The account state when `family` may still be served: the user exists, is
    /// enabled and unquarantined, the credential epoch and the session floor
    /// still hold and, for a key family, its key is active. `None` means the
    /// session is revoked.
    pub fn session_admission(
        &self,
        family: &FamilyGenerationSnapshot,
    ) -> Option<UserDirectoryState> {
        let state = self.state_by_user_id(&family.user_id)?;
        if !state.admits_session_opened_at(family.created_at_ns)
            || state.credential_epoch != family.credential_epoch
        {
            return None;
        }
        if family.credential_id.is_empty() {
            // Password (SCRAM) family: password login must not be disabled.
            return (!state.password_login_disabled).then_some(state);
        }
        let record = self
            .lookup_auth_key(&family.user_id, &family.credential_id)
            .ok()??;
        (record.is_active()
            && record.credential_version == state.credential_epoch
            && record.algorithm == AuthKeyAlgorithm::Ed25519)
            .then_some(state)
    }

    pub(super) fn fence_after_write(&self) -> FenceNotice<'_> {
        FenceNotice {
            directory: self,
            accounts: Vec::new(),
        }
    }
}
