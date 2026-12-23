//! Reading a source that another account may rearrange: a snapshot, a data
//! directory, an artifact. The source is resolved once; every file and
//! directory of it is then opened name by name through directory handles,
//! following no link at any depth. A copy writes the same way.

use std::ffi::{OsStr, OsString};
use std::fs::{File, Permissions};
use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use super::unix as platform;
#[cfg(windows)]
use super::windows as platform;

/// What one entry of a listed directory is; a link is [`EntryKind::Other`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryKind {
    Dir,
    File,
    Other,
}

/// `path` as the source of a copy. A link on the way is followed only if
/// nobody but root or the caller could have put it there (Unix); on Windows
/// the entry itself must not be a reparse point.
pub(crate) fn resolve_source(path: &Path) -> io::Result<PathBuf> {
    platform::resolve_source(path)
}

/// Opens the regular file at the resolved `path`, following no link.
pub(crate) fn open_strict(path: &Path) -> io::Result<File> {
    platform::open_strict(path)
}

/// Lists the directory at the resolved `path`, following no link.
pub(crate) fn list_strict(path: &Path) -> io::Result<Vec<(OsString, EntryKind)>> {
    platform::list_strict(path)
}

/// [`open_strict`] of the source file `path`.
pub fn open_source_file(path: &Path) -> io::Result<File> {
    open_strict(&resolve_source(path)?)
}

/// A directory a copy writes into, held by its handle: what is created in it
/// goes through no link.
pub(crate) struct OutputDir(platform::Output);

impl OutputDir {
    /// The existing directory `path`, reached like a source.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        platform::Output::open(&resolve_source(path)?).map(Self)
    }

    /// The directory `name` in this one, created if it is not there.
    pub(crate) fn dir(&self, name: &OsStr) -> io::Result<Self> {
        self.0.dir(name).map(Self)
    }

    /// The new file `name`, on Unix with the permission bits of `like`:
    /// anything already there, a link included, refuses.
    pub(crate) fn create(&self, name: &OsStr, like: Option<&Permissions>) -> io::Result<File> {
        self.0.create(name, like)
    }

    /// Makes the entries durable; a failure is logged only.
    pub(crate) fn sync(&self) {
        self.0.sync()
    }
}

/// The refusal of anything that is not what the walk may open. It names
/// nothing: the entry may not be the caller's to see.
pub(super) fn refused() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "refusing a source entry that is a link or not a regular file",
    )
}
