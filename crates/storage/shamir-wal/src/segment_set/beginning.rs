//! Durable start-sequence marker for a retained WAL directory.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use shamir_storage::error::{DbError, DbResult};

use super::{seg_file_name, wal_io_error};

const MARKER_NAME: &str = "WAL_START";
const TEMP_NAME: &str = "WAL_START.tmp";
const MAGIC: &[u8; 4] = b"WALS";
const VERSION: u8 = 1;
const BODY_LEN: usize = 13;
const MARKER_LEN: usize = BODY_LEN + 4;

fn corruption(path: &Path, detail: &str) -> DbError {
    DbError::Storage(format!(
        "WAL start marker {path:?} {detail}; restore a complete known-good WAL backup, not WAL_START alone (the marker may be stale), before reopening"
    ))
}

fn marker_io_error(context: String, error: std::io::Error) -> DbError {
    wal_io_error(
        format!(
            "{context}; check marker access/permissions and restore a complete known-good WAL backup, not WAL_START alone (the marker may be stale), if it is unreadable"
        ),
        error,
    )
}

fn require_regular_file(path: &Path, description: &str) -> DbResult<()> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            corruption(path, &format!("is missing ({description})"))
        } else {
            wal_io_error(format!("inspect {description} {path:?}"), error)
        }
    })?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(corruption(
            path,
            &format!("is not a regular, non-symlink file ({description})"),
        ));
    }
    Ok(())
}

fn canonical_wal_path(dir: &Path, first: u64) -> PathBuf {
    dir.join(seg_file_name(first))
}

fn verify_first_wal(dir: &Path, first: u64) -> DbResult<()> {
    let wal_path = canonical_wal_path(dir, first);
    require_regular_file(&wal_path, "the first canonical WAL segment")
}

/// Read the first retained segment sequence, or `None` when `WAL_START` is absent.
pub(super) fn read(dir: &Path) -> DbResult<Option<u64>> {
    let marker = dir.join(MARKER_NAME);
    match fs::symlink_metadata(&marker) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(marker_io_error(
                format!("inspect WAL start marker {marker:?}"),
                error,
            ))
        }
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.file_type().is_file() => {
            return Err(corruption(&marker, "is not a regular, non-symlink file"));
        }
        Ok(_) => {}
    }

    let file = File::open(&marker)
        .map_err(|error| marker_io_error(format!("open WAL start marker {marker:?}"), error))?;
    let opened_metadata = file.metadata().map_err(|error| {
        marker_io_error(format!("inspect opened WAL start marker {marker:?}"), error)
    })?;
    if !opened_metadata.is_file() {
        return Err(corruption(&marker, "is not a regular file"));
    }

    // Read at most one byte beyond the format size so oversized files are rejected
    // without allowing an unbounded allocation from damaged storage.
    let mut bytes = Vec::with_capacity(MARKER_LEN + 1);
    file.take((MARKER_LEN + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| marker_io_error(format!("read WAL start marker {marker:?}"), error))?;
    if bytes.len() != MARKER_LEN {
        return Err(corruption(&marker, "has an invalid length"));
    }
    if &bytes[..4] != MAGIC || bytes[4] != VERSION {
        return Err(corruption(
            &marker,
            "has an invalid magic or unsupported version",
        ));
    }

    let expected_crc = u32::from_le_bytes([bytes[13], bytes[14], bytes[15], bytes[16]]);
    if crc32fast::hash(&bytes[..BODY_LEN]) != expected_crc {
        return Err(corruption(&marker, "failed its checksum"));
    }
    let first = u64::from_le_bytes([
        bytes[5], bytes[6], bytes[7], bytes[8], bytes[9], bytes[10], bytes[11], bytes[12],
    ]);
    verify_first_wal(dir, first)?;
    Ok(Some(first))
}

pub(super) fn sync_directory(dir: &Path) -> DbResult<()> {
    shamir_storage::durable_dir::sync_dir(dir)
        .map_err(|error| wal_io_error(format!("sync WAL start directory {dir:?}"), error))
}

fn remove_stale_temp(path: &Path) -> DbResult<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(wal_io_error(format!("inspect stale WAL start temp {path:?}"), error)),
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Err(corruption(
            path,
            "is a directory, not a removable stale temporary file; remove it manually after inspection",
        )),
        // remove_file unlinks a symlink itself; it does not follow its target.
        Ok(_) => fs::remove_file(path)
            .map_err(|error| wal_io_error(format!("remove stale WAL start temp {path:?}"), error)),
    }
}

/// Atomically rename a fully synced start marker into place.
///
/// Directory durability is deliberately separate: after this returns `Ok`, the
/// visible marker is the commit point even if syncing its directory fails.
pub(super) fn publish(dir: &Path, first: u64) -> DbResult<()> {
    verify_first_wal(dir, first)?;

    let marker = dir.join(MARKER_NAME);
    let temp = dir.join(TEMP_NAME);
    remove_stale_temp(&temp)?;

    let mut bytes = Vec::with_capacity(MARKER_LEN);
    bytes.extend_from_slice(MAGIC);
    bytes.push(VERSION);
    bytes.extend_from_slice(&first.to_le_bytes());
    let crc = crc32fast::hash(&bytes);
    bytes.extend_from_slice(&crc.to_le_bytes());

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|error| wal_io_error(format!("create WAL start temp {temp:?}"), error))?;
    file.write_all(&bytes)
        .map_err(|error| wal_io_error(format!("write WAL start temp {temp:?}"), error))?;
    file.sync_all()
        .map_err(|error| wal_io_error(format!("sync WAL start temp {temp:?}"), error))?;
    drop(file);

    fs::rename(&temp, &marker).map_err(|error| {
        wal_io_error(
            format!("publish WAL start marker {temp:?} -> {marker:?}"),
            error,
        )
    })?;
    Ok(())
}
