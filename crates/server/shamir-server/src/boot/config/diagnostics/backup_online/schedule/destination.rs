//! Scheduled-destination checks of the backup registry, moved out of
//! `registry.rs` (layout): revalidation of the boot-canonical root and the
//! offline-equivalent destination validation shared by operator and
//! scheduled starts. No config, no engine calls: pure path validation plus
//! the private-dir check.

use std::path::Path;

use crate::sync::durability::backup::online::progress::{BackupStage, CancelFlag};
use crate::sync::durability::backup::online::protocol::{OnlineBackupError, OnlineBackupFailure};

/// Revalidate the boot-canonical root without creating or repairing it.
/// Check cancellation before blocking preflight and again before handing
/// off to the protocol (which mkdirs the timestamp child before its first
/// cancellation check). Once I/O starts, cancellation is cooperative.
/// Like retention, this assumes trusted operators do not replace the root
/// or its parents concurrently with the run.
pub(in crate::boot::config::diagnostics::backup_online) fn scheduled_preflight(
    to: &Path,
    data_dir: &Path,
    cancel: &CancelFlag,
) -> Result<(), OnlineBackupError> {
    let check_cancel = || {
        if cancel.is_cancelled() {
            Err(OnlineBackupError::Cancelled {
                stage: BackupStage::Preparing,
                cleanup: None,
            })
        } else {
            Ok(())
        }
    };
    let invalid = |error| OnlineBackupError::Failed {
        stage: BackupStage::Preparing,
        source: OnlineBackupFailure::Io(error),
        cleanup: None,
    };
    check_cancel()?;
    let canonical = to.canonicalize().map_err(invalid)?;
    if canonical != to {
        return Err(invalid(std::io::Error::other(
            "scheduled backup destination no longer matches its boot-canonical path",
        )));
    }
    check_cancel()?;
    validate_canonical_destination(to, &canonical, data_dir, true)
        .map_err(|error| invalid(std::io::Error::other(error)))?;
    check_cancel()?;
    shamir_private_dir::verify_private_dir(to).map_err(invalid)?;
    check_cancel()
}

/// Offline-backup-equivalent destination validation: absolute, and its
/// nearest existing canonical ancestor must not be inside (or equal to) the
/// source data dir.
pub(in crate::boot::config::diagnostics::backup_online) fn validate_destination(
    to: &Path,
    data_dir: &Path,
) -> Result<(), super::super::StartBackupError> {
    if !to.is_absolute() {
        return Err(super::super::StartBackupError::InvalidDestination(format!(
            "destination must be absolute: {}",
            to.display()
        )));
    }
    let to_canonical = canonicalize_nearest_existing_ancestor(to)?;
    validate_canonical_destination(to, &to_canonical, data_dir, false)
}

/// Configured-root allowlist check: the destination must be an absolute
/// path with no `..` component that lives inside (or equal to) at least one
/// of the configured absolute root directories.
///
/// Nearest-existing ancestor walk: `symlink_metadata` drives the upward
/// walk — only `ErrorKind::NotFound` continues upward, any other error is
/// propagated (fail closed), and a DANGLING symlink is treated as "exists"
/// so the subsequent `canonicalize` fails and propagates. An existing
/// proper ancestor (non-empty suffix) must RESOLVE to a directory: the
/// ancestor is canonicalized first (following its symlink) and the check
/// runs on the resolved path — an alias to a directory is accepted. The
/// destination's non-existent suffix is appended to the canonical
/// ancestor — the suffix components are already-vetted `file_name`s
/// (relative roots and `..` are rejected up front). Symlinks are not
/// special-cased beyond that: an alias resolving OUTSIDE every root fails
/// the canonical `starts_with` containment, while an alias resolving
/// inside a root is permitted (operator-trusted local directories).
///
/// ALL configured roots are validated before anything is permitted:
/// relative roots are forbidden outright, and a configuration with no
/// valid root denies every destination. The caller owns which roots to
/// pass (a startup validation pass may use the same walk separately).
pub(in crate::boot::config::diagnostics::backup_online) fn validate_allowed_destination(
    to: &Path,
    roots: &[std::path::PathBuf],
) -> Result<(), super::super::StartBackupError> {
    if !to.is_absolute() {
        return Err(super::super::StartBackupError::InvalidDestination(format!(
            "destination must be absolute: {}",
            to.display()
        )));
    }
    if to
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(super::super::StartBackupError::InvalidDestination(format!(
            "destination must not contain '..' components: {}",
            to.display()
        )));
    }
    let to_canonical = destination_canonical_within_existing(to)?;
    // Validate ALL roots first: one invalid root denies (fail closed), and
    // an empty configuration has no valid root at all.
    if roots.is_empty() {
        return Err(super::super::StartBackupError::InvalidDestination(
            "no backup destination roots are configured".to_string(),
        ));
    }
    let mut root_canonicals = Vec::with_capacity(roots.len());
    for root in roots {
        if !root.is_absolute() {
            return Err(super::super::StartBackupError::InvalidDestination(format!(
                "configured destination root must be absolute: {}",
                root.display()
            )));
        }
        if !root.is_dir() {
            return Err(super::super::StartBackupError::InvalidDestination(format!(
                "configured destination root must be an existing directory: {}",
                root.display()
            )));
        }
        root_canonicals.push(root.canonicalize().map_err(|error| {
            super::super::StartBackupError::InvalidDestination(format!(
                "canonicalize configured root {}: {error}",
                root.display()
            ))
        })?);
    }
    if root_canonicals
        .iter()
        .any(|root| to_canonical.starts_with(root))
    {
        return Ok(());
    }
    Err(super::super::StartBackupError::InvalidDestination(format!(
        "destination is outside every configured root: {}",
        to.display()
    )))
}

/// Canonical form of `to`, built from its nearest existing ancestor plus
/// the not-yet-existing suffix. The walk uses `symlink_metadata` so ONLY
/// `ErrorKind::NotFound` moves upward; dangling links and I/O errors fail
/// closed (a dangling link passes the walk and then fails `canonicalize`).
fn destination_canonical_within_existing(
    to: &Path,
) -> Result<std::path::PathBuf, super::super::StartBackupError> {
    let invalid = |message: String| super::super::StartBackupError::InvalidDestination(message);
    let io =
        |error: std::io::Error, path: &Path| invalid(format!("probe {}: {error}", path.display()));
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut current = to;
    let ancestor = loop {
        match std::fs::symlink_metadata(current) {
            Ok(_) => break current,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io(error, current)),
        }
        let Some(name) = current.file_name() else {
            return Err(invalid(format!(
                "no existing ancestor for destination {}",
                to.display()
            )));
        };
        let Some(parent) = current.parent() else {
            return Err(invalid(format!(
                "no existing ancestor for destination {}",
                to.display()
            )));
        };
        suffix.push(name.to_os_string());
        current = parent;
    };
    let mut canonical = ancestor
        .canonicalize()
        .map_err(|error| invalid(format!("canonicalize {}: {error}", ancestor.display())))?;
    // A proper ancestor (the destination has a suffix below it) must RESOLVE
    // to a real directory: the canonical form follows a symlinked ancestor,
    // so an alias to a directory is accepted while a dangling link already
    // failed `canonicalize` above and stays failed.
    if !suffix.is_empty() && !canonical.is_dir() {
        return Err(invalid(format!(
            "nearest existing ancestor of {} is not a directory: {}",
            to.display(),
            ancestor.display()
        )));
    }
    for component in suffix.iter().rev() {
        canonical.push(component);
    }
    Ok(canonical)
}

fn validate_canonical_destination(
    to: &Path,
    to_canonical: &Path,
    data_dir: &Path,
    reject_ancestor: bool,
) -> Result<(), super::super::StartBackupError> {
    let source_canonical = data_dir.canonicalize().map_err(|error| {
        super::super::StartBackupError::InvalidDestination(format!(
            "canonicalize source {}: {error}",
            data_dir.display()
        ))
    })?;
    if to_canonical.starts_with(&source_canonical) {
        return Err(super::super::StartBackupError::InvalidDestination(format!(
            "destination is inside (or equal to) the source data dir: {}",
            to.display()
        )));
    }
    if reject_ancestor && source_canonical.starts_with(to_canonical) {
        return Err(super::super::StartBackupError::InvalidDestination(format!(
            "scheduled destination is an ancestor of the source data dir: {}",
            to.display()
        )));
    }
    Ok(())
}

/// Canonicalize `path` if it exists, else walk up to the nearest existing
/// ancestor and append the non-canonical suffix (offline precedent).
fn canonicalize_nearest_existing_ancestor(
    path: &Path,
) -> Result<std::path::PathBuf, super::super::StartBackupError> {
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut current = path;
    loop {
        if current.exists() {
            let mut canonical = current.canonicalize().map_err(|error| {
                super::super::StartBackupError::InvalidDestination(format!(
                    "canonicalize {}: {error}",
                    current.display()
                ))
            })?;
            for component in suffix.iter().rev() {
                canonical.push(component);
            }
            return Ok(canonical);
        }
        let Some(parent) = current.parent() else {
            return Err(super::super::StartBackupError::InvalidDestination(format!(
                "no existing ancestor for {}",
                path.display()
            )));
        };
        suffix.push(current.file_name().unwrap_or_default().to_os_string());
        current = parent;
    }
}
