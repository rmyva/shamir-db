//! Server-facing restore: a read-only liveness probe before the swap, the
//! server audit entry after it. Restored data of an older format keeps the
//! entry pending until `format-migrate` or the first start writes it.

pub use shamir_sync::restore::*;

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use shamir_connect::common::time::UnixNanos;
use shamir_sync::durability::maintenance_lock::open_to_probe;
use shamir_sync::format_stamp::{inspect_gate, EpochPolicy, StampError};

use crate::offline_access::{AuditRecordError, OfflineAudit};

/// Where a pending entry waits, at the top of the data directory.
pub const PENDING_AUDIT_FILE: &str = ".shamir_restore_audit";

/// The most a pending entry takes.
const PENDING_LIMIT: u64 = 4096;

/// Why a completed restore is not in the server's audit log. The restored data
/// is in place all the same, and its log is as the snapshot had it.
#[derive(Debug, thiserror::Error)]
pub enum RestoreRecordError {
    /// The snapshot has no `server_meta/`.
    #[error("the snapshot holds no server metadata, so there is no audit chain key")]
    NoServerMeta,
    /// The restored directory could not be locked, or the pending entry not
    /// read or written.
    #[error("data directory: {0}")]
    Io(#[from] std::io::Error),
    /// The restored data is of an older format; the entry is pending.
    #[error(
        "the restored data is of an older format: `format-migrate` or the first start writes \
         the entry ({0})"
    )]
    Deferred(#[source] StampError),
    /// This binary must not write the restored directory's format.
    #[error("data directory format: {0}")]
    Format(#[from] StampError),
    /// The pending entry does not decode.
    #[error("pending entry: {0}")]
    Pending(#[from] rmp_serde::decode::Error),
    /// The system clock could not produce a timestamp.
    #[error("system clock unavailable")]
    Clock,
    /// The snapshot's audit log is broken, or did not take the entry.
    #[error("server audit log: {0}")]
    Audit(#[from] AuditRecordError),
}

/// Details of the server audit entry of one restore.
#[derive(Debug, Serialize, Deserialize)]
pub struct PendingRestoreAudit {
    pub snapshot: String,
    pub files_restored: u64,
    pub users_quarantined: u64,
}

/// Restore `from` into `data_dir` with a read-only liveness probe unless forced.
/// Pre-publication refusals preserve the target byte-for-byte; swap failure
/// variants are separate, and `SwapPartialFailure` may leave the path absent.
/// A restore that could not be audited is logged and still succeeds.
pub fn restore(from: &Path, data_dir: &Path, force: bool) -> Result<RestoreReport, RestoreError> {
    let (report, unrecorded) = restore_with_record(from, data_dir, force)?;
    if let Some(why) = unrecorded {
        tracing::warn!(%why, "restore is not in the server audit log");
    }
    Ok(report)
}

/// [`restore`], telling the caller why the server audit log has no entry.
pub fn restore_with_record(
    from: &Path,
    data_dir: &Path,
    force: bool,
) -> Result<(RestoreReport, Option<RestoreRecordError>), RestoreError> {
    restore_under(from, data_dir, force, &EpochPolicy::compiled())
}

/// [`restore_with_record`] by a binary whose format epochs are `policy`.
pub(crate) fn restore_under(
    from: &Path,
    data_dir: &Path,
    force: bool,
    policy: &EpochPolicy,
) -> Result<(RestoreReport, Option<RestoreRecordError>), RestoreError> {
    let report = restore_with_probe(from, data_dir, force, probe_target_stopped_read_only)?;
    // After the swap: the entry continues the chain of the restored log. A
    // failure cannot undo the restore, so it is reported instead.
    let unrecorded = record(from, data_dir, &report, policy).err();
    Ok((report, unrecorded))
}

/// Chains a `restore` entry to the restored audit log. A log that does not
/// verify is left untouched: an entry would not mend it, and the server
/// refuses to start on it.
fn record(
    from: &Path,
    data_dir: &Path,
    report: &RestoreReport,
    policy: &EpochPolicy,
) -> Result<(), RestoreRecordError> {
    if !data_dir.join("server_meta").is_dir() {
        return Err(RestoreRecordError::NoServerMeta);
    }
    let _lock = crate::maintenance_lock::acquire(data_dir)?;
    // One the snapshot brought along belongs to an earlier restore.
    let marker = data_dir.join(PENDING_AUDIT_FILE);
    remove_if_present(&marker)?;
    let entry = audit_details(from, report);
    match append(data_dir, &entry, policy) {
        Err(RestoreRecordError::Format(
            older @ (StampError::OlderEpoch { .. } | StampError::AbsentOlderBase { .. }),
        )) => {
            write_pending(&marker, &entry)?;
            Err(RestoreRecordError::Deferred(older))
        }
        other => other,
    }
}

/// What the `restore` entry says about `report`.
pub(crate) fn audit_details(from: &Path, report: &RestoreReport) -> PendingRestoreAudit {
    PendingRestoreAudit {
        snapshot: from
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        files_restored: report.files_restored,
        users_quarantined: report.users_quarantined as u64,
    }
}

/// Writes the entry a restore left pending, if any. The caller holds the
/// data-directory lock and no store of `server_meta/` or the audit log.
pub(crate) fn record_pending(
    data_dir: &Path,
    policy: &EpochPolicy,
) -> Result<bool, RestoreRecordError> {
    let marker = data_dir.join(PENDING_AUDIT_FILE);
    let file = match open_to_probe(&marker) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let mut bytes = Vec::new();
    file.take(PENDING_LIMIT).read_to_end(&mut bytes)?;
    append(data_dir, &rmp_serde::from_slice(&bytes)?, policy)?;
    remove_if_present(&marker)?;
    Ok(true)
}

fn append(
    data_dir: &Path,
    entry: &PendingRestoreAudit,
    policy: &EpochPolicy,
) -> Result<(), RestoreRecordError> {
    inspect_gate(data_dir, policy)?;
    let now_ns = UnixNanos::try_now().map_err(|_| RestoreRecordError::Clock)?;
    let Some(audit) = OfflineAudit::open_in(data_dir)? else {
        return Err(RestoreRecordError::NoServerMeta);
    };
    audit.append("restore", "", entry, now_ns.0)?;
    Ok(())
}

fn write_pending(marker: &Path, entry: &PendingRestoreAudit) -> Result<(), RestoreRecordError> {
    let bytes = rmp_serde::to_vec_named(entry).map_err(AuditRecordError::from)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(marker)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(())
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Probe server lock artifacts using read-only handles; never initialize
/// metadata. A lock that is a link, a FIFO or anything else is refused.
fn probe_target_stopped_read_only(data_dir: &Path) -> Result<(), RestoreError> {
    const LOCK_FILES: [&str; 3] = [
        ".shamir.lock",
        "server_meta/lock",
        "shamir_db_meta.redb/lock",
    ];
    let mut held = Vec::new();
    for relative in LOCK_FILES {
        let path = data_dir.join(relative);
        let file = match open_to_probe(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(RestoreError::Io(error)),
        };
        match file.try_lock_shared() {
            Ok(()) => held.push(file),
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(RestoreError::ServerRunning(data_dir.to_path_buf()))
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(RestoreError::Io(error)),
        }
    }
    drop(held);
    Ok(())
}
