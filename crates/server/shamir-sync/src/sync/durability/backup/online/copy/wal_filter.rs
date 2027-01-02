use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::super::copy_types::{CopiedFile, CopyError, CopyOptions, CopyPassResult};
use super::super::manifest::BACKUP_META_FILE_NAME;
use super::super::progress::CancelFlag;
use super::audit_rounds::{
    active_log_reappearance_is_unsafe, destination_archive_names, unlisted_destination_audit_file,
    UnlistedAudit, ACTIVE_REOPEN_ROUNDS,
};
use super::{run_copy_pass_inner, SealGate};
use crate::sync::durability::audit_chain_files::{audit_capture_is_stable, AUDIT_CAPTURE_ROUNDS};
use crate::sync::durability::backup::MANIFEST_FILE_NAME;

/// How one pass treats the audit chain files of its source root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AuditFiles {
    InOrder,
    AfterAnchor,
    Only,
}

/// Which WAL directory (if any) a pass walks, and the captured
/// first-live segment bound for it. `Ordinary` is a plain directory:
/// no WAL names carry special meaning. `Repository`/`System` carry the
/// captured bound; `None` means the floor is UNKNOWN (a legacy capture
/// that predates `first_segment`), which is deliberately distinct from
/// a known floor of `Some(0)` (nothing is dead): an unknown floor may
/// never strip supposedly-dead segments, because that would copy
/// obsolete files the next restore would replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WalScope {
    Ordinary,
    Repository(Option<u64>),
    System(Option<u64>),
}

impl WalScope {
    /// The captured first-live bound of this scope, if any. `None` is
    /// BOTH "not a WAL directory" and "bound unknown"; which of the two
    /// applies is decided by [`WalScope::matches_dir`], never by this
    /// value alone.
    pub(super) fn floor(&self) -> Option<u64> {
        match self {
            WalScope::Ordinary => None,
            WalScope::Repository(first) | WalScope::System(first) => *first,
        }
    }

    /// Whether `dir` is the WAL directory this scope governs: the pass
    /// root for a repository WAL, the fixed system-WAL directory name
    /// for the data-directory pass. The system name is matched exactly,
    /// plus ASCII-case-insensitively on Windows and macOS (case
    /// aliases of `shamir_db_meta.redb.shamirwal`), and ONLY as a direct
    /// child of the source root — a nested unrelated directory keeps the
    /// scope's ordinary listing behavior.
    pub(super) fn matches_dir(
        &self,
        dir: &Path,
        source_root: &Path,
        system_wal_dir: &Path,
    ) -> bool {
        match self {
            WalScope::Ordinary => false,
            WalScope::Repository(_) => dir == source_root,
            WalScope::System(_) => {
                dir == system_wal_dir
                    || (cfg!(any(windows, target_os = "macos"))
                        && dir.parent() == Some(source_root)
                        && dir.file_name().and_then(OsStr::to_str).is_some_and(|name| {
                            name.eq_ignore_ascii_case("shamir_db_meta.redb.shamirwal")
                        }))
            }
        }
    }
}

/// Engine-internal pass rules shared by the copy loops.
pub(super) struct PassRules<'a> {
    pub(super) skip_top_level_dirs: &'a [&'a str],
    pub(super) skip_top_level_files: &'a [&'a str],
    pub(super) exclude_dirs: &'a [PathBuf],
    pub(super) wal_scope: WalScope,
    pub(super) cancel: &'a CancelFlag,
    pub(super) options: &'a CopyOptions,
    pub(super) gate: Option<&'a SealGate>,
    pub(super) preauth: &'a BTreeMap<String, (String, u64)>,
    pub(super) audit_files: AuditFiles,
    pub(super) defines_snapshot: bool,
}

/// Whether `name` is the `WAL_START` start marker itself. Case is
/// matched exactly on case-sensitive filesystems, and ASCII-case
/// insensitively on Windows and macOS (NTFS and the default APFS are
/// case-insensitive), so a `wal_start` alias can neither dodge the
/// unknown-floor refusal nor survive as a copied data file.
fn is_wal_start_marker(name: &OsStr) -> bool {
    if name == OsStr::new("WAL_START") {
        return true;
    }
    #[cfg(any(windows, target_os = "macos"))]
    if let Some(text) = name.to_str() {
        return text.eq_ignore_ascii_case("WAL_START");
    }
    false
}

/// Whether `name` is the in-progress `WAL_START.tmp` variant, matched
/// with the same case policy as [`is_wal_start_marker`].
fn is_wal_start_tmp(name: &OsStr) -> bool {
    if name == OsStr::new("WAL_START.tmp") {
        return true;
    }
    #[cfg(any(windows, target_os = "macos"))]
    if let Some(text) = name.to_str() {
        return text.eq_ignore_ascii_case("WAL_START.tmp");
    }
    false
}

/// One refusal predicate shared by the system WAL directory and a
/// declared repository WAL root: a captured WAL directory that still
/// carries its `WAL_START` marker with NO captured first-segment bound
/// is refused outright. The floor is unknown there, so dead segments
/// cannot be identified — silently stripping the marker and copying the
/// directory would ship obsolete files a restore would replay. A
/// `WAL_START.tmp` alone is only an interrupted rename: ignored. A
/// legacy WAL with no marker at all copies in full.
pub(super) fn wal_start_without_floor(floor: Option<u64>, entries: &[PathBuf]) -> bool {
    floor.is_none()
        && entries
            .iter()
            .any(|entry| entry.file_name().is_some_and(is_wal_start_marker))
}

/// WAL_START (and its in-progress `.tmp` variant) is always excluded;
/// canonical dead segments and sidecars are excluded only when a
/// captured first-live bound is available — an unknown bound strips
/// nothing but the markers themselves, so obsolete files are never
/// copied in place of a refusal.
pub(super) fn skip_wal_entry(name: &OsStr, first_segment: Option<u64>) -> bool {
    if is_wal_start_marker(name) || is_wal_start_tmp(name) {
        return true;
    }
    let Some(first_segment) = first_segment else {
        return false;
    };
    let Some(name) = name.to_str() else {
        return false;
    };
    let Some(stem) = name
        .strip_suffix(".wal")
        .or_else(|| name.strip_suffix(".meta.tmp"))
        .or_else(|| name.strip_suffix(".meta"))
    else {
        return false;
    };
    if stem.len() < 8 || !stem.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    if stem.len() > 8 && stem.starts_with('0') {
        return false;
    }
    stem.parse::<u64>().is_ok_and(|seq| seq < first_segment)
}

/// The captured first-live segment of the SYSTEM WAL must be in the copied
/// list, exactly as the protocol requires for a repository WAL: a floor
/// without its segment would publish a snapshot that silently lacks the
/// journal the engine replays. Direct child `shamir_db_meta.redb.shamirwal`
/// of the data dir, canonical `{first:08}.wal` name; the directory spelling
/// is ASCII-case-insensitive on Windows and macOS.
fn has_system_wal_first_segment(files: &[CopiedFile], first: u64) -> bool {
    let expected = format!("{first:08}.wal");
    files.iter().any(|file| {
        let Some((dir, name)) = file.rel_path.rsplit_once('/') else {
            return false;
        };
        name == expected
            && (dir == "shamir_db_meta.redb.shamirwal"
                || (cfg!(any(target_os = "windows", target_os = "macos"))
                    && dir.eq_ignore_ascii_case("shamir_db_meta.redb.shamirwal")))
    })
}

/// Data-dir pass: preserve the legacy test entry point while applying a
/// pinned system-WAL floor in protocol passes when provided.
pub(super) fn run_data_dir_copy_pass(
    source_root: &Path,
    dest_root: &Path,
    exclude_dirs: &[PathBuf],
    defines_snapshot: bool,
    system_wal_first: Option<u64>,
    cancel: &CancelFlag,
    options: &CopyOptions,
) -> Result<CopyPassResult, CopyError> {
    let rules = PassRules {
        skip_top_level_dirs: &["cache"],
        skip_top_level_files: &[MANIFEST_FILE_NAME, BACKUP_META_FILE_NAME],
        audit_files: AuditFiles::AfterAnchor,
        defines_snapshot,
        exclude_dirs,
        wal_scope: WalScope::System(system_wal_first),
        cancel,
        options,
        gate: None,
        preauth: &BTreeMap::new(),
    };
    // Phase 1: every other file, both anchor stores included.
    let mut result = run_copy_pass_inner(source_root, dest_root, &rules)?;
    // Phase 2: the audit chain files, listed only now. Two BOUNDED budgets
    // drive the loop: unstable rounds (an archive keeps appearing) and the
    // rotation window's reopen attempts (the active name is absent between the
    // appender's rename and its immediate reopen).
    let mut unstable_rounds = 0usize;
    let mut reopen_attempts = 0usize;
    // Preserve the pass-entry destination archive set: pass D may have copied
    // archives that pass E's first stable round must compare against when
    // proving a genuine rotation behind a stale destination active log.
    let mut previous_stable_archives = Some(destination_archive_names(dest_root, cancel)?);
    // Retain rotation evidence across the rename-to-reopen window: the archive
    // may be observed in the stable round that still omits audit.log, while the
    // active log reappears only in the following stable round.
    let mut reopen_archive_evidence = false;
    // Track the active-log presence of each stable source listing separately
    // from the destination archive baseline: a same-name active file can
    // reappear with replacement bytes and no archive evidence.
    let mut previous_stable_active_present: Option<bool> = None;
    loop {
        if cancel.is_cancelled() {
            return Err(CopyError::Cancelled);
        }
        let audit = run_copy_pass_inner(
            source_root,
            dest_root,
            &PassRules {
                audit_files: AuditFiles::Only,
                // The next round captures an unsettled log again.
                defines_snapshot: false,
                ..rules
            },
        )?;
        // The audit phase's counters include work from every capture round,
        // including unstable rounds and rounds followed by a retry: a source
        // that vanishes inside one round's corrective re-copy is counted
        // missing in that round, even when a later accepted round defines the
        // snapshot.
        let round_archives: BTreeSet<String> = audit
            .files
            .iter()
            .filter(|file| file.rel_path != "audit.log")
            .map(|file| file.rel_path.clone())
            .collect();
        result.changed_files += audit.changed_files;
        result.missing_files += audit.missing_files;
        let settled = audit.unsettled_files == 0 || !defines_snapshot;
        if settled && audit_capture_is_stable(source_root, &audit, cancel)? {
            let current_active_present =
                audit.files.iter().any(|file| file.rel_path == "audit.log");
            let saw_new_archive = previous_stable_archives.as_ref().is_some_and(|previous| {
                round_archives
                    .iter()
                    .any(|archive| !previous.contains(archive))
            });
            if active_log_reappearance_is_unsafe(
                previous_stable_active_present,
                current_active_present,
                reopen_archive_evidence,
            ) {
                if cancel.is_cancelled() {
                    return Err(CopyError::Cancelled);
                }
                return Err(CopyError::AuditArchiveLost);
            }
            previous_stable_archives = Some(round_archives);
            previous_stable_active_present = Some(current_active_present);
            // Nothing is deleted from the destination: a reserved audit name
            // this round did not capture — copied by pass D or by an earlier
            // unstable round — refuses the pass before the manifest exists.
            if cancel.is_cancelled() {
                return Err(CopyError::Cancelled);
            }
            match unlisted_destination_audit_file(dest_root, &audit.files, cancel)? {
                None => {
                    if cancel.is_cancelled() {
                        return Err(CopyError::Cancelled);
                    }
                    result.files.extend(audit.files);
                    if let WalScope::System(Some(first)) = rules.wal_scope {
                        if !has_system_wal_first_segment(&result.files, first) {
                            return Err(CopyError::Io {
                                path: source_root
                                    .join("shamir_db_meta.redb.shamirwal")
                                    .join(format!("{first:08}.wal")),
                                source: std::io::Error::new(
                                    std::io::ErrorKind::InvalidData,
                                    "captured first-live system WAL segment is missing from the copied files",
                                ),
                            });
                        }
                    }
                    return Ok(result);
                }
                Some(UnlistedAudit::Archive) => {
                    if cancel.is_cancelled() {
                        return Err(CopyError::Cancelled);
                    }
                    return Err(CopyError::AuditArchiveLost);
                }
                Some(UnlistedAudit::ActiveLog) => {
                    // Give the active name a bounded chance to reopen, even
                    // without archive evidence. Evidence is accumulated only
                    // from rounds in which the active name remains missing;
                    // the transition guard rejects an unsupported reappearance.
                    reopen_archive_evidence |= saw_new_archive;
                    reopen_attempts += 1;
                    if reopen_attempts > ACTIVE_REOPEN_ROUNDS {
                        if cancel.is_cancelled() {
                            return Err(CopyError::Cancelled);
                        }
                        return Err(CopyError::AuditArchiveLost);
                    }
                    if cancel.is_cancelled() {
                        return Err(CopyError::Cancelled);
                    }
                    continue;
                }
            }
        }
        unstable_rounds += 1;
        if unstable_rounds >= AUDIT_CAPTURE_ROUNDS {
            if cancel.is_cancelled() {
                return Err(CopyError::Cancelled);
            }
            return Err(CopyError::AuditFilesUnstable {
                rounds: AUDIT_CAPTURE_ROUNDS,
            });
        }
    }
}

/// Data-dir pass: everything outside `exclude_dirs`, skipping the private
/// `cache` subtree and manifest files, in TWO phases.
///
/// Phase 1 captures every other pass file, including `audit_checkpoint/` and
/// `server_meta/`, but not `audit.log` or its rotation archives. Phase 2 lists
/// and captures the audit chain only after phase 1, archives in ascending name
/// order before the active log. This ordering ensures anchors only name bytes
/// already durable and present before phase 2's listing: checkpoint flushes
/// before writing its row; rotation fsyncs, renames, reopens, dir-syncs, then
/// persists both anchors. The log is append-only and rotation only adds an
/// archive. Thus phase 2 sees bytes covered by captured anchors, including an
/// archive created between phase 1 listing and anchor capture. A single early
/// listing could miss that archive.
///
/// Phase 2 re-lists after each capture and repeats if an archive appeared;
/// each round recopies the listing because rotation can move active-log bytes
/// into an archive. It allows four unstable rounds plus three active-log
/// reopen attempts (seven rounds total, a count bound). A stable round needs
/// no unlisted audit file, except an active-log-only leftover may trigger
/// reopen. Exhaustion fails with typed [`CopyError::AuditFilesUnstable`].
/// The manifest describes the accepted round; counters include all work.
/// NOTHING is deleted from the destination. An uncaptured reserved audit file
/// from any round/pass yields path-free [`CopyError::AuditArchiveLost`] before
/// manifest write. An unlisted archive always refuses. An active-log leftover
/// is retryable only when the accepted round proves a new archive; a same-name
/// replacement alone is insufficient. A new archive name does not prove chain
/// continuity. Phase-1 anchors may name those bytes; inventory self-verification
/// also refuses. Cleanup only attempts to remove the whole run directory; it
/// can fail and leave it behind. A later eligible tick may start fresh; same-run
/// retry is not guaranteed. A source vanishing during corrective re-copy/hash
/// is MISSING for that round: rotation moved it into an archive, which the next
/// listing captures. Other passes fail with typed I/O errors for vanished files.
///
/// Retention may delete an archive between listing and copy; a vanished file
/// is excluded. Stable captured archives do not trigger `AuditArchiveLost`;
/// unsupported active-log reappearance does, even without a leftover copy.
/// Retention keeps the newest archive, which may hold a just-persisted anchor;
/// a needed prefix already gone before capture remains the documented limit,
/// and boot validates the saved anchor against the copied chain.
///
/// KNOWN LIMIT: live `server_meta` is copied file by file outside every seal,
/// not as a consistent-point snapshot. The copier's hash/inventory check never
/// opens the store. Phase F's `OnlineBackupPort::validate_copied_data_dir` is
/// a no-op by default; the server adapter opens a disposable clone of copied
/// `server_meta`, `audit_checkpoint` and audit files, then validates the copied
/// anchor against that chain. This detects mixed images, but cannot recover
/// missing bytes. Without that hook (older servers/manual copies), boot is the
/// last resort. [`CopyError::AuditArchiveLost`] guards audit files only.
pub(crate) fn run_wal_copy_pass(
    source: &Path,
    dest: &Path,
    first: Option<u64>,
    cancel: &CancelFlag,
    options: &CopyOptions,
    gate: Option<&SealGate>,
    preauth: &BTreeMap<String, (String, u64)>,
) -> Result<CopyPassResult, CopyError> {
    run_copy_pass_inner(
        source,
        dest,
        &PassRules {
            skip_top_level_dirs: &[],
            skip_top_level_files: &[],
            audit_files: AuditFiles::InOrder,
            defines_snapshot: gate.is_some(),
            exclude_dirs: &[],
            wal_scope: WalScope::Repository(first),
            cancel,
            options,
            gate,
            preauth,
        },
    )
}
