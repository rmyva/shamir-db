//! The data-directory maintenance lock. Never opened through a link, and never
//! rewritten when the same file also has another name: offline commands may run
//! with more rights than whoever controls the directory. Probes of lock files
//! open them the same way.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use fs4::fs_std::FileExt;
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_OPEN_REPARSE_POINT,
};

/// Second line of the lock file from the start of a server to its clean stop.
const RUNNING_MARK: &str = "\nrunning";

/// Shared ownership boundary for server startup and offline maintenance.
/// The returned file must outlive every repository handle opened under it.
pub fn acquire(data_dir: &Path) -> io::Result<File> {
    acquire_with(data_dir, |error| error)
}

pub fn acquire_with<E: From<io::Error>>(
    data_dir: &Path,
    lock_error: impl FnOnce(io::Error) -> E,
) -> Result<File, E> {
    let mut file = open_no_follow(&data_dir.join(".shamir.lock"))?;
    file.try_lock_exclusive().map_err(lock_error)?;
    // Diagnostic only: failure to refresh the PID must not release ownership.
    // Never truncate before acquiring: a losing contender must not erase it.
    // Another holder leaves the server's mark as it found it.
    let running = has_mark(&mut file);
    write_holder(&mut file, running);
    Ok(file)
}

/// Marks the directory as held by a running server. `true` if the mark was
/// still there: the server before this one did not stop cleanly.
pub fn mark_running(file: &mut File) -> bool {
    let unclean = has_mark(file);
    write_holder(file, true);
    unclean
}

/// Takes the mark back at the end of a clean stop.
pub fn mark_stopped(file: &mut File) {
    write_holder(file, false);
}

fn has_mark(file: &mut File) -> bool {
    let mut content = String::new();
    file.seek(SeekFrom::Start(0))
        .and_then(|_| Read::by_ref(file).take(64).read_to_string(&mut content))
        .is_ok()
        && content.ends_with(RUNNING_MARK)
}

fn write_holder(file: &mut File, running: bool) {
    let mark = if running { RUNNING_MARK } else { "" };
    if has_one_name(file) && file.set_len(0).is_ok() {
        let _ = file
            .seek(SeekFrom::Start(0))
            .and_then(|_| write!(file, "{}{mark}", std::process::id()))
            .and_then(|()| file.flush());
    }
}

/// Opens an existing lock file read-only, to see whether someone holds it.
/// Fails like [`open_no_follow`] on anything but a regular file.
pub fn open_to_probe(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    open_regular(path, options)
}

/// Opens or creates the entry itself.
fn open_no_follow(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    open_regular(path, options)
}

/// The entry itself, never what a link there points to; anything but a
/// regular file is refused.
fn open_regular(path: &Path, mut options: OpenOptions) -> io::Result<File> {
    let not_regular = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        )
    };
    // Non-blocking: a planted FIFO must not hang the caller.
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    let file = match options.open(path) {
        Ok(file) => file,
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => return Err(not_regular()),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    #[cfg(windows)]
    let link = meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    #[cfg(not(windows))]
    let link = false;
    if link || !meta.is_file() {
        return Err(not_regular());
    }
    Ok(file)
}

/// A hard link would make the lock file someone else's file as well.
#[cfg(unix)]
fn has_one_name(file: &File) -> bool {
    file.metadata().is_ok_and(|meta| meta.nlink() == 1)
}

#[cfg(windows)]
fn has_one_name(file: &File) -> bool {
    // SAFETY: plain data that the call below overwrites.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open while `file` lives and `info` is writable.
    let read = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    read != 0 && info.nNumberOfLinks == 1
}
