//! Typed refusals of the key-administration mutations.

use shamir_connect::common::error::Error;

/// Why an enrollment was not committed.
#[derive(Debug, thiserror::Error)]
pub enum AuthKeyEnrollError {
    /// The account's credential epoch is not the one the caller expected.
    #[error("account credentials changed")]
    CredentialsChanged,
    /// Refusal or storage failure of the directory.
    #[error(transparent)]
    Directory(#[from] Error),
}

/// Why a revocation was not reported as done.
#[derive(Debug, thiserror::Error)]
pub enum AuthKeyRevokeError {
    /// The key is the only way left into the account.
    #[error("cannot revoke the last usable recovery credential")]
    LastRecoveryCredential,
    /// Refusal or storage failure of the directory.
    #[error(transparent)]
    Directory(#[from] Error),
}

impl AuthKeyRevokeError {
    /// Whether the revocation may be committed despite this error: a storage
    /// failure can follow the commit, a policy refusal never does.
    pub fn may_have_committed(&self) -> bool {
        matches!(
            self,
            Self::Directory(Error::Encoding(_) | Error::StorageFailed)
        )
    }
}
