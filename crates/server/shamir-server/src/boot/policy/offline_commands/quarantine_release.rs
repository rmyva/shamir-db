//! Offline operator release of the restore credential quarantine.
//!
//! Runs with the server stopped: it takes the data-dir maintenance lock
//! (refusing when a live server holds it), asks for a new password and
//! delegates the audited release to
//! [`shamir_server_security::auth_keys::release_restored_quarantine`]. The
//! password and keys of the snapshot never come back. The release is audited
//! in the user directory (`ReleaseQuarantine`) and in the server's audit log
//! (`release_quarantine`).

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Serialize;
use shamir_connect::common::error::Error;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::password::validate_password;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::user_record::UserRecord;
use shamir_sync::format_stamp::{inspect_gate, EpochPolicy, StampError};
use shamir_sync::meta_port::MetaError;
use zeroize::Zeroizing;

use crate::bootstrap::{password_verifier, BOOTSTRAP_TOKEN_FILE};
use crate::config::KdfConfig;
use crate::offline_access::{AuditRecordError, OfflineAudit};
use crate::server_meta::ServerMetaStore;

/// Arguments for one offline quarantine release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantineReleaseArgs {
    /// Account to release; it gets a new password.
    pub user: String,
    /// Audit actor recorded with the release.
    pub actor: String,
}

/// Outcome of one offline quarantine release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantineReleaseReport {
    /// Account the release ran against.
    pub user: String,
    /// `true` when the quarantine was cleared; `false` when it was
    /// already released (idempotent no-op, no password asked).
    pub released: bool,
}

/// Offline release failures.
#[derive(Debug, thiserror::Error)]
pub enum ReleaseError {
    /// A live server appears to hold the data-dir maintenance lock.
    #[error("server appears to be running against data dir {0}")]
    Locked(PathBuf),
    /// Unexpected maintenance-lock acquisition failure.
    #[error("maintenance lock: {0}")]
    Lock(#[from] std::io::Error),
    #[error("format stamp: {0}")]
    FormatStamp(#[from] StampError),
    /// The system clock could not produce a timestamp.
    #[error("system clock unavailable")]
    Clock,
    /// `--user` or `--actor` was empty.
    #[error("empty user or actor")]
    EmptyArgument,
    /// No acceptable new password; nothing was released.
    #[error("new password {0}; the account stays quarantined")]
    NewPassword(&'static str),
    /// Deriving the new password verifier failed.
    #[error("new password derivation: {0}")]
    Derive(Error),
    /// The restored bootstrap-token record could not be cleared.
    #[error("bootstrap token record: {0}")]
    BootstrapToken(#[from] MetaError),
    /// The audited directory release failed.
    #[error("credential release: {0}")]
    Release(#[from] shamir_server_security::auth_keys::QuarantineReleaseError),
    /// The server's audit log did not verify or did not take the entry.
    #[error("server audit log: {0}")]
    Audit(#[from] AuditRecordError),
}

/// Details of the server audit entry.
#[derive(Serialize)]
struct ReleaseDetails<'a> {
    actor: &'a str,
}

/// Release the post-restore credential quarantine of `args.user` in the
/// stopped server's data directory, audited with `args.actor`.
/// `read_password` is asked only for a quarantined account.
pub fn run(
    data_dir: &Path,
    args: &QuarantineReleaseArgs,
    kdf: &KdfConfig,
    read_password: impl FnOnce() -> Result<Zeroizing<Vec<u8>>, ReleaseError>,
) -> Result<QuarantineReleaseReport, ReleaseError> {
    if args.user.is_empty() || args.actor.is_empty() {
        return Err(ReleaseError::EmptyArgument);
    }
    // Hold the maintenance lock across the whole release: refuses when a
    // live server holds it, and keeps offline writers serialized.
    let _lock = shamir_sync::durability::maintenance_lock::acquire_with(data_dir, |_| {
        ReleaseError::Locked(data_dir.to_path_buf())
    })?;
    inspect_gate(data_dir, &EpochPolicy::compiled())?;
    let now_ns = UnixNanos::try_now().map_err(|_| ReleaseError::Clock)?;
    let kdf = KdfParams {
        memory_kb: kdf.memory_kb,
        time: kdf.time,
        parallelism: kdf.parallelism,
        argon2_version: kdf.argon2_version,
    };
    let mut audit = None;
    let released = shamir_server_security::auth_keys::release_restored_quarantine(
        &data_dir.join("users"),
        &args.user,
        &args.actor,
        now_ns.0,
        |user| -> Result<UserRecord, ReleaseError> {
            let password = read_password()?;
            validate_password(&password).map_err(|e| match e {
                Error::InvalidPassword(reason) => ReleaseError::NewPassword(reason),
                _ => ReleaseError::NewPassword("refused"),
            })?;
            let verifier = password_verifier(&password, &kdf).map_err(ReleaseError::Derive)?;
            // Verified before anything changes: a broken history refuses.
            audit = OfflineAudit::open_in(data_dir)?.map(|audit| (audit, user.to_owned()));
            match &audit {
                Some((audit, _)) => {
                    let details = ReleaseDetails { actor: &args.actor };
                    audit.intend("release_quarantine", user, &details, now_ns.0)?;
                    // Before the release: a crash in between leaves the account
                    // quarantined, never with a password the next boot replaces.
                    forget_bootstrap_token(audit.meta(), data_dir, user, now_ns.0)?;
                }
                None => tracing::warn!("release: no server metadata, no server audit entry"),
            }
            Ok(verifier)
        },
    )?;
    if let Some((audit, user)) = audit.filter(|_| released) {
        let details = ReleaseDetails { actor: &args.actor };
        audit.append("release_quarantine", &user, &details, now_ns.0)?;
    }
    Ok(QuarantineReleaseReport {
        user: args.user.clone(),
        released,
    })
}

/// A snapshot taken before the first token login brings the unused token
/// record back; once it is expired the next boot's sweep would replace the
/// password of `user` with a random one.
fn forget_bootstrap_token(
    meta: &ServerMetaStore,
    data_dir: &Path,
    user: &str,
    now_ns: u64,
) -> Result<(), ReleaseError> {
    let token = meta.read_bootstrap_token_state(now_ns)?;
    if !token.active || token.username.as_deref() != Some(user) {
        return Ok(());
    }
    meta.consume_bootstrap_token()?;
    // Only the default file inside this data dir: a path elsewhere may belong
    // to another instance.
    let file = data_dir.join(BOOTSTRAP_TOKEN_FILE);
    if let Err(e) = std::fs::remove_file(&file) {
        if e.kind() != ErrorKind::NotFound {
            tracing::warn!(
                ?e,
                "release: failed to delete the dead bootstrap token file"
            );
        }
    }
    Ok(())
}
