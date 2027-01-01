//! Offline operator release of the post-restore credential quarantine.
//!
//! `restore::restore` quarantines every restored account, so neither SCRAM
//! nor auth-key login succeeds until an operator explicitly releases the
//! quarantine. This module is the audited offline entry point: it opens the
//! user directory (which fails while a server holds it), asks for the new
//! password verifier only when the account is quarantined, delegates to
//! `FjallUserDirectory::release_credential_quarantine` (new password, revoked
//! keys and lifted quarantine in one batch) and drops the directory handle to
//! release the fjall lock.

use std::path::Path;

use shamir_connect::common::error::Error;
use shamir_connect::server::user_record::UserRecord;

/// Errors surfaced by the offline release path.
#[derive(Debug, thiserror::Error)]
pub enum QuarantineReleaseError {
    #[error("open users directory: {0}")]
    Open(#[from] fjall::Error),
    #[error("release credential quarantine: {0}")]
    Directory(#[from] Error),
}

/// Release the post-restore credential quarantine of `username`, installing
/// the verifier `new_verifier` builds from the name the account is stored
/// under; its error leaves the account quarantined. Returns `Ok(true)` when the
/// quarantine was cleared, `Ok(false)` when the account was not quarantined
/// (idempotent; `new_verifier` is not called). The release is audited with
/// `actor`.
pub fn release_restored_quarantine<E: From<QuarantineReleaseError>>(
    users_dir: &Path,
    username: &str,
    actor: &str,
    now_ns: u64,
    new_verifier: impl FnOnce(&str) -> Result<UserRecord, E>,
) -> Result<bool, E> {
    let directory = crate::user_directory::FjallUserDirectory::open(users_dir)
        .map_err(QuarantineReleaseError::from)?;
    let username = directory
        .stored_name(username)
        .map_err(QuarantineReleaseError::from)?
        .ok_or_else(|| QuarantineReleaseError::from(Error::UserNotFound))?;
    let metadata = directory
        .auth_credential_metadata(&username)
        .map_err(QuarantineReleaseError::from)?
        .ok_or_else(|| QuarantineReleaseError::from(Error::UserNotFound))?;
    if !metadata.credentials_quarantined {
        return Ok(false);
    }
    let verifier = new_verifier(&username)?;
    let released = directory
        .release_credential_quarantine(&username, &verifier, actor, now_ns)
        .map_err(QuarantineReleaseError::from)?;
    // Drop the handle before returning so the fjall lock is released even
    // though `directory`'s borrow lives only within this function anyway.
    drop(directory);
    Ok(released)
}
