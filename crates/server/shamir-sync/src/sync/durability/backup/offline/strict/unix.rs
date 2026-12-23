//! `openat` walks: each name is opened in the handle of its directory with
//! `O_NOFOLLOW`.

use std::collections::VecDeque;
use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::{self, File, Metadata, Permissions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::ptr;

// The address of the thread's `errno`: `readdir` reports an error only there,
// and leaves it alone at the end of the stream.
#[cfg(any(target_os = "android", target_os = "netbsd", target_os = "openbsd"))]
use libc::__errno as errno_location;
#[cfg(target_os = "linux")]
use libc::__errno_location as errno_location;
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
use libc::__error as errno_location;

use super::open::{refused, EntryKind};

/// The most links the resolution of one source follows.
const MAX_LINKS: usize = 40;

/// How a directory is opened on the way down: search is all it needs.
#[cfg(any(target_os = "linux", target_os = "android"))]
const THROUGH: libc::c_int = libc::O_PATH | libc::O_DIRECTORY;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const THROUGH: libc::c_int = libc::O_RDONLY | libc::O_DIRECTORY;

fn c_name(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| refused())
}

/// `openat` below `dir`, or of an absolute `name`; a link is refused.
fn open_at(dir: Option<&OwnedFd>, name: &CStr, flags: libc::c_int) -> io::Result<OwnedFd> {
    let dir = dir.map_or(libc::AT_FDCWD, AsRawFd::as_raw_fd);
    let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `name` is NUL-terminated and `dir` is open or `AT_FDCWD`.
    let fd = unsafe { libc::openat(dir, name.as_ptr(), flags) };
    if fd < 0 {
        let error = io::Error::last_os_error();
        return Err(match error.raw_os_error() {
            // A link where a file or directory has to be.
            Some(libc::ELOOP | libc::ENOTDIR | libc::EMLINK) => refused(),
            _ => error,
        });
    }
    // SAFETY: `fd` was just opened and nothing else owns it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// The handle of the resolved directory `path`, opened name by name from `/`.
fn directory(path: &Path) -> io::Result<OwnedFd> {
    // A relative path would be walked from `/` all the same.
    if !path.is_absolute() {
        return Err(refused());
    }
    let mut dir = open_at(None, c"/", THROUGH)?;
    for part in path.components() {
        match part {
            Component::RootDir => {}
            Component::Normal(name) => dir = open_at(Some(&dir), &c_name(name)?, THROUGH)?,
            _ => return Err(refused()),
        }
    }
    Ok(dir)
}

pub(super) fn open_strict(path: &Path) -> io::Result<File> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(refused());
    };
    let parent = directory(parent)?;
    // Non-blocking: a FIFO planted here opens at once and is then refused.
    let flags = libc::O_RDONLY | libc::O_NONBLOCK;
    let file = File::from(open_at(Some(&parent), &c_name(name)?, flags)?);
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(refused());
    }
    // A hard link brings another account's file under this name; root would
    // read it for the owner of the directory.
    // SAFETY: `geteuid` has no preconditions.
    let root = unsafe { libc::geteuid() } == 0;
    if root && meta.nlink() > 1 && meta.uid() != File::from(parent).metadata()?.uid() {
        return Err(refused());
    }
    Ok(file)
}

/// Closes the stream, and with it its descriptor.
struct Stream(*mut libc::DIR);

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: the stream is open and closed only here.
        unsafe {
            libc::closedir(self.0);
        }
    }
}

pub(super) fn list_strict(path: &Path) -> io::Result<Vec<(OsString, EntryKind)>> {
    let through = directory(path)?;
    let readable = open_at(Some(&through), c".", libc::O_RDONLY | libc::O_DIRECTORY)?;
    let fd = readable.into_raw_fd();
    // SAFETY: `fd` is an open directory that the stream takes over.
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        // SAFETY: the stream did not take `fd`; it is closed once.
        unsafe {
            libc::close(fd);
        }
        return Err(error);
    }
    let stream = Stream(stream);
    let mut entries = Vec::new();
    loop {
        // SAFETY: the address is this thread's `errno`.
        unsafe { *errno_location() = 0 };
        // SAFETY: the stream is open and used by this thread only.
        let entry = unsafe { libc::readdir(stream.0) };
        if entry.is_null() {
            // SAFETY: as above.
            return match unsafe { *errno_location() } {
                0 => Ok(entries),
                code => Err(io::Error::from_raw_os_error(code)),
            };
        }
        // The entry may be shorter than the struct: no reference to `d_name`.
        // SAFETY: `d_name` is NUL-terminated and lives until the next read.
        let name = unsafe { CStr::from_ptr(ptr::addr_of!((*entry).d_name).cast()) };
        if name == c"." || name == c".." {
            continue;
        }
        // SAFETY: plain data that the call below overwrites.
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: `name` is NUL-terminated and `stat` is writable.
        let status = unsafe {
            libc::fstatat(
                through.as_raw_fd(),
                name.as_ptr(),
                &mut stat,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if status != 0 {
            return Err(io::Error::last_os_error());
        }
        let kind = match stat.st_mode & libc::S_IFMT {
            libc::S_IFDIR => EntryKind::Dir,
            libc::S_IFREG => EntryKind::File,
            _ => EntryKind::Other,
        };
        entries.push((OsString::from_vec(name.to_bytes().to_vec()), kind));
    }
}

/// A readable handle of a directory to write into.
pub(super) struct Output(OwnedFd);

impl Output {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let through = directory(path)?;
        open_at(Some(&through), c".", libc::O_RDONLY | libc::O_DIRECTORY).map(Self)
    }

    pub(super) fn dir(&self, name: &OsStr) -> io::Result<Self> {
        let name = c_name(name)?;
        // SAFETY: `name` is NUL-terminated and the handle is open.
        if unsafe { libc::mkdirat(self.0.as_raw_fd(), name.as_ptr(), 0o777) } != 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
        }
        // Whatever was there has to be a directory, not a link to one.
        open_at(Some(&self.0), &name, libc::O_RDONLY | libc::O_DIRECTORY).map(Self)
    }

    pub(super) fn create(&self, name: &OsStr, like: Option<&Permissions>) -> io::Result<File> {
        let name = c_name(name)?;
        let mode = like.map_or(0o666, |like| like.mode() & 0o777);
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW;
        // SAFETY: `name` is NUL-terminated, the handle is open and the mode is
        // passed as the variadic argument `O_CREAT` reads.
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_CLOEXEC,
                mode as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` was just opened and nothing else owns it.
        Ok(File::from(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    pub(super) fn sync(&self) {
        // SAFETY: the handle is open.
        if unsafe { libc::fsync(self.0.as_raw_fd()) } != 0 {
            let error = io::Error::last_os_error();
            tracing::warn!(%error, "copy: directory fsync failed");
        }
    }
}

/// Whether only root or the account `me` can have put a link owned by `link`
/// into the directory `holder`.
fn placed_by_us(link: u32, holder: &Metadata, me: u32) -> bool {
    let ours = |uid: u32| uid == 0 || uid == me;
    // In a sticky directory nobody else can replace it.
    ours(link) && ours(holder.uid()) && (holder.mode() & 0o022 == 0 || holder.mode() & 0o1000 != 0)
}

pub(super) fn resolve_source(path: &Path) -> io::Result<PathBuf> {
    // SAFETY: `geteuid` has no preconditions.
    let me = unsafe { libc::geteuid() };
    let mut rest: VecDeque<OsString> = names(&std::path::absolute(path)?).collect();
    let mut resolved = PathBuf::from("/");
    let mut links = 0;
    while let Some(name) = rest.pop_front() {
        if name == OsStr::new("..") {
            resolved.pop();
            continue;
        }
        let next = resolved.join(&name);
        let meta = fs::symlink_metadata(&next)?;
        if !meta.is_symlink() {
            resolved = next;
            continue;
        }
        links += 1;
        if links > MAX_LINKS || !placed_by_us(meta.uid(), &fs::metadata(&resolved)?, me) {
            return Err(refused());
        }
        let target = fs::read_link(&next)?;
        if target.is_absolute() {
            resolved = PathBuf::from("/");
        }
        for name in names(&target).rev() {
            rest.push_front(name);
        }
    }
    Ok(resolved)
}

fn names(path: &Path) -> impl DoubleEndedIterator<Item = OsString> + '_ {
    path.components().filter_map(|part| match part {
        Component::Normal(name) => Some(name.to_os_string()),
        Component::ParentDir => Some(OsString::from("..")),
        _ => None,
    })
}
