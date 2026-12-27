//! Path rules for repository directories.

use std::io;
use std::path::{Component, Path, PathBuf};

use crate::types::value::QueryValue;

const WAL_SUFFIX: &str = ".shamirwal";

/// Entries of the data directory the server keeps for itself; never a user
/// repository (`shamir_db_default_main.redb` is one and is not listed).
const SERVER_ENTRIES: [&str; 9] = [
    "server_meta",
    "audit_checkpoint",
    "audit",
    "cache",
    "counters",
    "api_tokens",
    "users",
    "shamir_db_meta.redb",
    "shamir_db_meta.redb.shamirwal",
];

/// Directory of a catalogued repository; `None` for one kept in memory.
pub(super) fn row_dir(row: &QueryValue) -> Option<PathBuf> {
    row.get("path")
        .and_then(QueryValue::as_str)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
}

// Case is folded: on Windows and macOS two spellings are one directory.
fn folded(path: &Path) -> Vec<String> {
    path.components()
        .map(|part| part.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect()
}

pub(super) fn same_dir(left: &Path, right: &Path) -> bool {
    folded(left) == folded(right)
}

/// One directory is the other or lies inside it.
pub(super) fn overlaps(left: &Path, right: &Path) -> bool {
    let (left, right) = (folded(left), folded(right));
    let shared = left.len().min(right.len());
    left[..shared] == right[..shared]
}

/// The journal of a disk repository is a sibling of its store directory.
pub(super) fn wal_dir(dir: &Path) -> PathBuf {
    match dir.file_name() {
        Some(name) => {
            let mut wal = name.to_os_string();
            wal.push(WAL_SUFFIX);
            dir.with_file_name(wal)
        }
        None => dir.join("shamirwal"),
    }
}

/// Only directories strictly inside the data directory, and outside the
/// server's own entries, are ever removed.
pub(super) fn is_managed(dir: &Path, root: Option<&Path>) -> bool {
    let Some(rest) = root.and_then(|root| dir.strip_prefix(root).ok()) else {
        return false;
    };
    let mut parts = rest.components();
    let Some(Component::Normal(first)) = parts.next() else {
        return false;
    };
    let first = first.to_string_lossy();
    parts.all(|part| matches!(part, Component::Normal(_)))
        && !SERVER_ENTRIES
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&first))
}

/// Something other than an empty directory is there.
pub(super) async fn holds_data(dir: &Path) -> bool {
    match tokio::fs::read_dir(dir).await {
        Ok(mut entries) => !matches!(entries.next_entry().await, Ok(None)),
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

/// The store or journal directory of a repository that is not there.
pub(in crate::shamir_db) async fn missing_dir(dir: &Path) -> Option<PathBuf> {
    for part in [dir.to_path_buf(), wal_dir(dir)] {
        if !tokio::fs::metadata(&part).await.is_ok_and(|m| m.is_dir()) {
            return Some(part);
        }
    }
    None
}

/// Store and journal directories of a repository.
pub(in crate::shamir_db) fn repo_parts(dir: &Path) -> [PathBuf; 2] {
    [dir.to_path_buf(), wal_dir(dir)]
}

async fn exists(path: &Path) -> bool {
    match tokio::fs::symlink_metadata(path).await {
        Ok(_) => true,
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

/// The directory or its journal is there.
pub(super) async fn is_taken(dir: &Path) -> bool {
    exists(dir).await || exists(&wal_dir(dir)).await
}

pub(super) async fn remove_tree(dir: &Path) -> io::Result<()> {
    match tokio::fs::remove_dir_all(dir).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn subdirectories(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            found.push(entry.path());
        }
    }
    Ok(found)
}

// A store directory, or a journal whose store is gone.
fn is_repository(dir: &Path) -> bool {
    let lone_journal = dir
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(WAL_SUFFIX))
        .is_some_and(|store| !dir.with_file_name(store).exists());
    lone_journal || (dir.join("keyspaces").is_dir() && dir.join("version").is_file())
}

/// Repository directories at `<root>/<dir>` and `<root>/<db>/<repo>`. Blocking.
pub(super) fn repository_dirs(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for top in subdirectories(root)? {
        if !is_managed(&top, Some(root)) {
            continue;
        }
        if is_repository(&top) {
            found.push(top);
            continue;
        }
        found.extend(
            subdirectories(&top)?
                .into_iter()
                .filter(|inner| is_repository(inner)),
        );
    }
    Ok(found)
}
