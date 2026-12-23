//! Windows has no `openat`: a handle is taken on the entry itself and has to
//! lie at the very path asked for, which a junction anywhere above breaks. A
//! directory is held while it is listed or written into.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions, Permissions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Storage::FileSystem::{
    GetFinalPathNameByHandleW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

use super::open::{refused, EntryKind};

/// The longest path the system returns, in UTF-16 units.
const MAX_FINAL_PATH: usize = 32 * 1024;

/// A path as text in one spelling: no verbatim prefix, `\` only, lower case.
fn spelling(path: &str) -> String {
    let path = path.replace('/', "\\");
    let plain = match path.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(&path).to_string(),
    };
    plain.trim_end_matches('\\').to_lowercase()
}

/// The handle must be at `path`: a reparse point above leads elsewhere.
fn require_at(file: &File, path: &Path) -> io::Result<()> {
    let mut buffer = vec![0u16; MAX_FINAL_PATH];
    // SAFETY: the handle is open while `file` lives; `buffer` is writable for
    // the length given. Flags 0: the normalized DOS form.
    let length = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            0,
        )
    };
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    let at = buffer.get(..length as usize).ok_or_else(refused)?;
    if spelling(&String::from_utf16_lossy(at)) != spelling(&path.to_string_lossy()) {
        return Err(refused());
    }
    Ok(())
}

pub(super) fn open_strict(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !meta.is_file() {
        return Err(refused());
    }
    require_at(&file, path)?;
    Ok(file)
}

/// The handle of the directory at `path`, held so that it cannot be renamed
/// away.
fn held_dir(path: &Path) -> io::Result<File> {
    let held = OpenOptions::new()
        .read(true)
        // No delete sharing.
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = held.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !meta.is_dir() {
        return Err(refused());
    }
    require_at(&held, path)?;
    Ok(held)
}

/// A directory to write into.
pub(super) struct Output {
    path: PathBuf,
    _held: File,
}

impl Output {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            _held: held_dir(path)?,
        })
    }

    pub(super) fn dir(&self, name: &OsStr) -> io::Result<Self> {
        let path = self.path.join(name);
        match fs::create_dir(&path) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        Self::open(&path)
    }

    pub(super) fn create(&self, name: &OsStr, _like: Option<&Permissions>) -> io::Result<File> {
        let path = self.path.join(name);
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)?;
        // Nothing is written to a file that did not land where it was asked
        // for.
        if let Err(error) = require_at(&file, &path) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        Ok(file)
    }

    /// NTFS offers no directory sync here.
    pub(super) fn sync(&self) {}
}

pub(super) fn list_strict(path: &Path) -> io::Result<Vec<(OsString, EntryKind)>> {
    let _held = held_dir(path)?;
    let mut entries = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        let kind = if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            EntryKind::Other
        } else if meta.is_dir() {
            EntryKind::Dir
        } else if meta.is_file() {
            EntryKind::File
        } else {
            EntryKind::Other
        };
        entries.push((entry.file_name(), kind));
    }
    Ok(entries)
}

pub(super) fn resolve_source(path: &Path) -> io::Result<PathBuf> {
    if fs::symlink_metadata(path)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(refused());
    }
    fs::canonicalize(path)
}
