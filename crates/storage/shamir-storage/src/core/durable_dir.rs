//! Directories that survive a power loss: a new one is lost on Linux until its
//! parent directory is synced. On other systems the sync is a no-op, as it is
//! for a new segment file.

use std::fs::DirBuilder;
use std::io;
use std::path::Path;
#[cfg(any(test, feature = "test-util"))]
use std::path::PathBuf;
#[cfg(any(test, feature = "test-util"))]
use std::sync::{Mutex, PoisonError};

/// Create the missing levels of `path`, syncing the parent of each one.
///
/// `true` if a level was missing. An existing path costs no sync. A level whose
/// parent could not be synced is removed, so a retry syncs it again. A caller
/// that finds a level another caller is still syncing does not wait for it.
pub fn create_dir_all_synced(path: &Path) -> io::Result<bool> {
    create_dir_all_synced_with(path, &DirBuilder::new())
}

/// [`create_dir_all_synced`] with the builder (and so the mode) of the caller.
pub fn create_dir_all_synced_with(path: &Path, builder: &DirBuilder) -> io::Result<bool> {
    let missing: Vec<&Path> = path
        .ancestors()
        .take_while(|dir| !dir.as_os_str().is_empty() && !dir.is_dir())
        .collect();
    if let Some(first_missing) = missing.last() {
        sync_existing_parent(parent_of(parent_of(first_missing)))?;
    }
    for dir in missing.iter().rev() {
        let created = match builder.create(dir) {
            Ok(()) => true,
            // Another caller made it and may not have synced it yet.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && dir.is_dir() => false,
            Err(e) => return Err(e),
        };
        if let Err(e) = sync_entry(parent_of(dir), Some(dir)) {
            if created {
                // Fails harmlessly if another caller has put something in it.
                let _ = std::fs::remove_dir(dir);
            }
            return Err(e);
        }
    }
    Ok(!missing.is_empty())
}

/// For a directory about to be used, once per open: create what is missing,
/// else sync its parent again, since a crash may have come between the creation
/// and the sync. A parent this account may not open, or one on a file system
/// without a sync of directories, is logged, not refused: the directory was there
/// before.
pub fn open_dir_synced(path: &Path) -> io::Result<()> {
    open_dir_synced_with(path, &DirBuilder::new())
}

/// [`open_dir_synced`] with the builder (and so the mode) of the caller.
pub fn open_dir_synced_with(path: &Path, builder: &DirBuilder) -> io::Result<()> {
    if create_dir_all_synced_with(path, builder)? {
        return Ok(());
    }
    sync_existing_parent(parent_of(path))
}

fn sync_existing_parent(parent: &Path) -> io::Result<()> {
    match sync_dir(parent) {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::PermissionDenied
                    | io::ErrorKind::InvalidInput
                    | io::ErrorKind::Unsupported
            ) =>
        {
            log::warn!("{e}");
            Ok(())
        }
        synced => synced,
    }
}

fn parent_of(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// Sync a directory, for entries that something else created in it.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    sync_entry(dir, None)
}

fn sync_entry(dir: &Path, new_entry: Option<&Path>) -> io::Result<()> {
    #[cfg(any(test, feature = "test-util"))]
    record(dir, new_entry)?;
    #[cfg(not(any(test, feature = "test-util")))]
    let _ = new_entry;
    sync_on_disk(dir)
        .map_err(|e| io::Error::new(e.kind(), format!("sync of directory {dir:?}: {e}")))
}

#[cfg(unix)]
fn sync_on_disk(dir: &Path) -> io::Result<()> {
    std::fs::File::open(dir)?.sync_all()
}

#[cfg(not(unix))]
fn sync_on_disk(_dir: &Path) -> io::Result<()> {
    Ok(())
}

/// Test seam: one directory sync, on every operating system.
#[cfg(any(test, feature = "test-util"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedDir {
    pub dir: PathBuf,
    /// The level whose creation this sync made durable.
    pub new_entry: Option<PathBuf>,
}

#[cfg(any(test, feature = "test-util"))]
static SYNCED: Mutex<Vec<SyncedDir>> = Mutex::new(Vec::new());
#[cfg(any(test, feature = "test-util"))]
static FAILING: Mutex<Vec<(PathBuf, io::ErrorKind)>> = Mutex::new(Vec::new());

#[cfg(any(test, feature = "test-util"))]
fn record(dir: &Path, new_entry: Option<&Path>) -> io::Result<()> {
    let mut failing = FAILING.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(at) = failing.iter().position(|(failed, _)| failed == dir) {
        let (_, kind) = failing.remove(at);
        return Err(io::Error::new(kind, "injected directory sync failure"));
    }
    SYNCED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(SyncedDir {
            dir: dir.to_path_buf(),
            new_entry: new_entry.map(Path::to_path_buf),
        });
    Ok(())
}

/// The syncs of directories at or below `root`, in order.
#[cfg(any(test, feature = "test-util"))]
pub fn synced_under(root: &Path) -> Vec<SyncedDir> {
    SYNCED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|synced| synced.dir.starts_with(root))
        .cloned()
        .collect()
}

/// Fail the next sync of `dir`.
#[cfg(any(test, feature = "test-util"))]
pub fn fail_next_sync_of(dir: &Path) {
    fail_next_sync_with(dir, io::ErrorKind::Other);
}

/// [`fail_next_sync_of`] with the kind of the error.
#[cfg(any(test, feature = "test-util"))]
pub fn fail_next_sync_with(dir: &Path, kind: io::ErrorKind) {
    FAILING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((dir.to_path_buf(), kind));
}
