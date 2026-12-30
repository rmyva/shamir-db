//! Opening a regular file without following a link, and its identity.

use std::fs::{self, File, OpenOptions};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
use std::path::Path;

/// Device and file number on Unix, volume serial number and file index on
/// Windows. A creation time is no identity: NTFS gives it to a successor.
pub(super) type FileId = [u64; 2];

/// `O_NOFOLLOW | O_NONBLOCK`: a planted pipe must not hang the caller. The
/// numbers differ by processor on Linux; `None` is a platform not checked.
#[cfg(unix)]
const OPEN_FLAGS: Option<i32> = if cfg!(any(target_os = "linux", target_os = "android")) {
    if cfg!(any(target_arch = "aarch64", target_arch = "arm")) {
        Some(0x8000 | 0x800)
    } else if cfg!(any(
        target_arch = "x86_64",
        target_arch = "x86",
        target_arch = "riscv64"
    )) {
        Some(0x20000 | 0x800)
    } else {
        None
    }
} else if cfg!(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
)) {
    Some(0x100 | 0x4)
} else {
    None
};

#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Opens the entry itself, never what a link there points to. Anything but a
/// regular file is refused with [`io::ErrorKind::InvalidInput`].
pub(super) fn open_regular(path: &Path) -> io::Result<(File, FileId)> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(not_regular());
    }
    open_entry(path)
}

/// The second half of [`open_regular`]: safe by itself when something else has
/// taken the name since the look at it.
pub(super) fn open_entry(path: &Path) -> io::Result<(File, FileId)> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(OPEN_FLAGS.ok_or(io::ErrorKind::Unsupported)?);
    #[cfg(windows)]
    options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    let file = options.open(path)?;
    let id = file_id(&file)?;
    Ok((file, id))
}

/// Identity of the entry at `path`, without opening its content.
#[cfg(unix)]
pub(super) fn entry_id(path: &Path) -> io::Result<FileId> {
    regular_id(&fs::symlink_metadata(path)?)
}

/// Identity of the entry at `path`, without opening its content.
#[cfg(windows)]
pub(super) fn entry_id(path: &Path) -> io::Result<FileId> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(not_regular());
    }
    let probe = OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    file_id(&probe)
}

#[cfg(unix)]
fn file_id(file: &File) -> io::Result<FileId> {
    regular_id(&file.metadata()?)
}

#[cfg(unix)]
fn regular_id(metadata: &fs::Metadata) -> io::Result<FileId> {
    if !metadata.is_file() {
        return Err(not_regular());
    }
    Ok([metadata.dev(), metadata.ino()])
}

/// `BY_HANDLE_FILE_INFORMATION`; each `FILETIME` is two `DWORD`s.
#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct HandleInfo {
    attributes: u32,
    times: [[u32; 2]; 3],
    volume: u32,
    size: [u32; 2],
    links: u32,
    index_high: u32,
    index_low: u32,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileInformationByHandle(handle: *mut std::ffi::c_void, info: *mut HandleInfo) -> i32;
}

#[cfg(windows)]
fn file_id(file: &File) -> io::Result<FileId> {
    const DIRECTORY_OR_REPARSE_POINT: u32 = 0x10 | 0x400;
    let mut info = HandleInfo::default();
    // SAFETY: `file` keeps the handle open during the call, and `info` is
    // writable and laid out as the Win32 structure; no pointer is kept.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.attributes & DIRECTORY_OR_REPARSE_POINT != 0 {
        return Err(not_regular());
    }
    let index = (u64::from(info.index_high) << 32) | u64::from(info.index_low);
    if index == 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the file system gives no file identity",
        ));
    }
    Ok([u64::from(info.volume), index])
}

fn not_regular() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "not a regular file")
}
