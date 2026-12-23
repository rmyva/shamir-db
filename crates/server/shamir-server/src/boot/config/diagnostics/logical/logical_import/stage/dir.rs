//! Attempt-owned sibling stage on the same volume as the target. It follows
//! the `logical_dump` staging conventions with a distinct prefix. A stale
//! stage from a crashed attempt is removed only when a sibling ownership
//! sidecar attributes it to the target whose import lock is held (full
//! target name plus full SHA-256 digest), or when it is an empty directory
//! with no sidecar at all. Publication is ONE
//! same-volume no-replace rename of the stage onto the absent target; a
//! platform or volume that cannot do it fails closed with a typed error.

#[cfg(unix)]
use std::fs::File;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tempfile::Builder;
use tokio_util::sync::CancellationToken;

use super::super::error::LogicalImportError;
use crate::boot::config::diagnostics::logical::no_replace::rename_no_replace;

const STAGE_PREFIX: &str = ".logical-import-";
const STAGE_RANDOM_LENGTH: usize = 6;
const STAGE_MARKER_SUFFIX: &str = ".owner";

/// Rename-retry policy: the deterministic close (graceful engine shutdown,
/// store-release barrier, receipt sync) happens BEFORE the rename, so any
/// remaining `ERROR_ACCESS_DENIED` (5) / `ERROR_SHARING_VIOLATION` (32) is a
/// straggler closing its last handle. Ten attempts with a 250 ms backoff
/// bound the wait at ≈2.25 s; every other error and every non-Windows
/// platform fails on the first attempt, immediately.
pub(crate) const RENAME_ATTEMPTS: u32 = 10;
const RENAME_BACKOFF: Duration = Duration::from_millis(250);

pub(crate) struct ImportStage {
    path: PathBuf,
    marker_path: PathBuf,
    marker_content: Vec<u8>,
    published: bool,
}

impl ImportStage {
    /// Create a uniquely named stage directory beside the target. Requires
    /// the import lock to be held (so stale-stage cleanup is exclusive).
    pub(crate) fn prepare(target: &Path) -> Result<Self, LogicalImportError> {
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let prefix = target_stage_prefix(target);
        let marker_content = target_marker_content(target);
        remove_stale(parent, &prefix, &marker_content)?;
        let mut builder = Builder::new();
        // The stage becomes the data directory: its owner's alone.
        #[cfg(unix)]
        builder.permissions(fs::Permissions::from_mode(0o700));
        let directory = builder
            .prefix(&prefix)
            .rand_bytes(STAGE_RANDOM_LENGTH)
            .tempdir_in(parent)
            .map_err(|e| stage_err(format!("cannot create stage in {}: {e}", parent.display())))?;
        // Detach: the stage must survive until publish/discard; TempDir's
        // automatic cleanup would race the rename commit point.
        let path = directory.keep();
        let marker_path = stage_marker_path(&path);
        if let Err(error) = write_marker_new(&marker_path, &marker_content) {
            let cleanup = fs::remove_dir_all(&path);
            let cleanup_message = cleanup
                .err()
                .map(|cleanup_error| format!("; cannot remove unmarked stage: {cleanup_error}"))
                .unwrap_or_default();
            return Err(stage_err(format!(
                "cannot write stage ownership sidecar {}: {error}{cleanup_message}",
                marker_path.display()
            )));
        }
        Ok(Self {
            path,
            marker_path,
            marker_content,
            published: false,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The rename is the publication commit point. It uses the platform's
    /// atomic no-replace primitive; unsupported platforms fail closed.
    /// Transient Windows sharing errors are retried a bounded number of times
    /// (see [`RENAME_ATTEMPTS`]). On Unix, parent directory sync follows.
    pub(crate) async fn publish(
        self,
        target: &Path,
        cancel: &CancellationToken,
    ) -> Result<(), LogicalImportError> {
        self.publish_with_parent_sync(target, cancel, sync_parent_directory)
            .await
    }

    pub(crate) fn sync_existing_target(target: &Path) -> Result<(), LogicalImportError> {
        Self::sync_existing_target_with_parent_sync(target, sync_parent_directory)
    }

    pub(super) fn sync_existing_target_with_parent_sync<F>(
        target: &Path,
        sync_parent: F,
    ) -> Result<(), LogicalImportError>
    where
        F: FnOnce(&Path) -> std::io::Result<()>,
    {
        sync_parent(target).map_err(|source| LogicalImportError::PublishedButNotDurable {
            target: target.display().to_string(),
            source,
        })
    }

    pub(super) async fn publish_with_parent_sync<F>(
        mut self,
        target: &Path,
        cancel: &CancellationToken,
        sync_parent: F,
    ) -> Result<(), LogicalImportError>
    where
        F: FnOnce(&Path) -> std::io::Result<()>,
    {
        let source = self.path.clone();
        // The ownership sidecar is deliberately NOT removed before the
        // rename: it stays beside the stage through the commit point, so a
        // failed rename leaves stage and ownership fully intact (no restore
        // logic) and a successful rename is observably sidecar-carrying.
        let mut attempts = 0u32;
        let result = rename_with_retry(
            || {
                attempts += 1;
                rename_no_replace(&source, target)
            },
            target,
            cancel,
        )
        .await;
        match result {
            Ok(()) => {
                self.published = true;
                // The ownership sidecar deliberately stays beside the stage
                // through the rename commit point (an observably published
                // target may briefly leave an orphan sidecar; it is reclaimed
                // by the next `prepare` over this target). The parent sync is
                // the durability decision, so the best-effort removal runs
                // AFTER it, on both the success and the failure path.
                let sync_result = sync_parent(target).map_err(|source| {
                    LogicalImportError::PublishedButNotDurable {
                        target: target.display().to_string(),
                        source,
                    }
                });
                let _ = remove_owned_marker(&self.marker_path, &self.marker_content);
                sync_result
            }
            // The sidecar was never removed, so a failed rename leaves both
            // the stage and its ownership intact — no restore is needed.
            Err(e) => Err(LogicalImportError::Publish(format!(
                "same-volume rename of {} onto {} failed after {attempts} attempt(s): {e}",
                self.path.display(),
                target.display()
            ))),
        }
    }

    /// Remove the stage after a failed or cancelled attempt. Nothing of the
    /// attempt is left behind (the lock file is removed by `ImportLock`).
    pub(crate) fn discard(self) -> Result<(), LogicalImportError> {
        if self.published {
            return Ok(());
        }
        fs::remove_dir_all(&self.path)
            .map_err(|e| stage_err(format!("cannot discard stage {}: {e}", self.path.display())))?;
        remove_owned_marker(&self.marker_path, &self.marker_content).map_err(|e| {
            stage_err(format!(
                "cannot discard stage ownership sidecar {}: {e}",
                self.marker_path.display()
            ))
        })
    }
}

fn sync_parent_directory(target: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let parent = target
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        File::open(parent)?.sync_all()
    }
    // Windows does not support opening directories for this durability sync.
    #[cfg(not(unix))]
    {
        let _ = target;
        Ok(())
    }
}

/// Refuse an existing non-empty target (callers inspect the target only
/// after acquiring the lock). An existing empty directory is removed so the
/// no-replace publish can use an absent target name.
pub(crate) fn prepare_target_name(target: &Path) -> Result<(), LogicalImportError> {
    match fs::symlink_metadata(target) {
        Err(_) => Ok(()),
        Ok(meta) if meta.is_dir() => {
            let mut entries = fs::read_dir(target).map_err(|e| {
                LogicalImportError::Target(format!(
                    "cannot inspect existing target {}: {e}",
                    target.display()
                ))
            })?;
            if entries.next().is_some() {
                return Err(LogicalImportError::Target(format!(
                    "target {} exists and is not empty",
                    target.display()
                )));
            }
            fs::remove_dir(target).map_err(|e| {
                LogicalImportError::Target(format!(
                    "cannot remove empty target {}: {e}",
                    target.display()
                ))
            })
        }
        Ok(_) => Err(LogicalImportError::Target(format!(
            "target {} exists and is not a directory",
            target.display()
        ))),
    }
}

fn target_stage_prefix(target: &Path) -> String {
    let name = target.file_name().unwrap_or(target.as_os_str());
    let digest = Sha256::digest(name.as_encoded_bytes());
    format!("{STAGE_PREFIX}{}-", hex::encode(&digest[..8]))
}

fn target_marker_content(target: &Path) -> Vec<u8> {
    let name = target.file_name().unwrap_or(target.as_os_str());
    let name_bytes = name.as_encoded_bytes();
    let digest = Sha256::digest(name_bytes);
    let mut content = b"logical-import-stage-owner-v1\n".to_vec();
    content.extend_from_slice(name_bytes);
    content.extend_from_slice(b"\n");
    content.extend_from_slice(hex::encode(digest).as_bytes());
    content
}

fn stage_marker_path(stage: &Path) -> PathBuf {
    let mut marker = stage.as_os_str().to_os_string();
    marker.push(STAGE_MARKER_SUFFIX);
    PathBuf::from(marker)
}

fn write_marker_new(path: &Path, content: &[u8]) -> std::io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    if let Err(error) = file.write_all(content) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

/// Bounded ownership read: reads at most `expected.len() + 1` bytes, so a
/// damaged, huge `.owner` file never allocates its full size. Longer or
/// different content is not ours.
fn marker_is_expected(path: &Path, expected: &[u8]) -> std::io::Result<bool> {
    let file = fs::File::open(path)?;
    let mut found = Vec::with_capacity(expected.len() + 1);
    file.take(expected.len() as u64 + 1)
        .read_to_end(&mut found)?;
    Ok(found == expected)
}

fn remove_owned_marker(path: &Path, expected: &[u8]) -> std::io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() || !marker_is_expected(path, expected)? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "stage ownership sidecar does not match this target",
        ));
    }
    fs::remove_file(path)
}

fn remove_stale(
    parent: &Path,
    prefix: &str,
    marker_content: &[u8],
) -> Result<(), LogicalImportError> {
    let Ok(entries) = fs::read_dir(parent) else {
        return Ok(());
    };
    let entries = entries.flatten().collect::<Vec<_>>();
    for entry in &entries {
        let name = entry.file_name();
        if !is_owned_stage_name(&name.to_string_lossy(), prefix)
            || !entry
                .file_type()
                .map(|file_type| file_type.is_dir())
                .unwrap_or(false)
        {
            continue;
        }
        let path = entry.path();
        let marker = stage_marker_path(&path);
        match fs::symlink_metadata(&marker) {
            Ok(metadata) if metadata.file_type().is_file() => {
                // Unmarked-but-nonempty, foreign-marked, longer, or
                // unreadable markers leave the stage untouched, without
                // failing import.
                if let Ok(true) = marker_is_expected(&marker, marker_content) {
                    fs::remove_dir_all(&path).map_err(|e| {
                        stage_err(format!("cannot remove stale stage {}: {e}", path.display()))
                    })?;
                    remove_owned_marker(&marker, marker_content).map_err(|e| {
                        stage_err(format!(
                            "cannot remove stale stage sidecar {}: {e}",
                            marker.display()
                        ))
                    })?;
                }
            }
            Ok(_) => {}
            // No sidecar at all: delete only an empty directory.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Ok(mut contents) = fs::read_dir(&path) {
                    if contents.next().is_none() {
                        let _ = fs::remove_dir(&path);
                    }
                }
            }
            Err(_) => {}
        }
    }
    for entry in entries {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(stage_name) = name.strip_suffix(STAGE_MARKER_SUFFIX) else {
            continue;
        };
        if !is_owned_stage_name(stage_name, prefix)
            || !entry
                .file_type()
                .map(|file_type| file_type.is_file())
                .unwrap_or(false)
            || !marker_is_expected(&entry.path(), marker_content).unwrap_or(false)
        {
            continue;
        }
        let stage = parent.join(stage_name);
        if matches!(
            fs::symlink_metadata(&stage),
            Err(ref error) if error.kind() == std::io::ErrorKind::NotFound
        ) {
            fs::remove_file(entry.path()).map_err(|e| {
                stage_err(format!(
                    "cannot remove orphan stage sidecar {}: {e}",
                    entry.path().display()
                ))
            })?;
        }
    }
    Ok(())
}

fn is_owned_stage_name(name: &str, prefix: &str) -> bool {
    let Some(random) = name.strip_prefix(prefix) else {
        return false;
    };
    random.len() == STAGE_RANDOM_LENGTH && random.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// `true` only for the transient Windows sharing errors a directory rename
/// hits while a handle inside is still open: `ERROR_ACCESS_DENIED` (5) and
/// `ERROR_SHARING_VIOLATION` (32). Every other error and every non-Windows
/// platform fails immediately.
fn is_transient_sharing_error(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(5) | Some(32))
}

/// Bounded retry of one same-volume rename, injectable for tests. Retries
/// ONLY transient Windows sharing errors, with a 250 ms backoff and the
/// cancellation token observed between attempts; a target that appeared
/// meanwhile and an exhausted budget fail with the LAST raw error (the
/// caller names the attempts). The rename is never re-run against an
/// existing target, so the no-replace guarantee is preserved.
pub(crate) async fn rename_with_retry<F>(
    mut rename: F,
    target: &Path,
    cancel: &CancellationToken,
) -> Result<(), std::io::Error>
where
    F: FnMut() -> std::io::Result<()>,
{
    let mut attempt = 1u32;
    loop {
        let error = match rename() {
            Ok(()) => return Ok(()),
            Err(e) => e,
        };
        if !is_transient_sharing_error(&error) {
            return Err(error);
        }
        // No-replace: if the target showed up, the next attempt must not
        // run — fail with the original error immediately.
        if target.symlink_metadata().is_ok() {
            return Err(error);
        }
        if attempt >= RENAME_ATTEMPTS {
            return Err(error);
        }
        attempt += 1;
        tokio::select! {
            () = tokio::time::sleep(RENAME_BACKOFF) => {}
            () = cancel.cancelled() => return Err(error),
        }
    }
}

fn stage_err(message: String) -> LogicalImportError {
    LogicalImportError::Stage(message)
}
