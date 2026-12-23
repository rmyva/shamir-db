//! Unix implementation: mode-`0700` real directory owned by the euid.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::Path;

/// Creates `path` (one level; the parent must exist) as a `0700` directory
/// owned by the current euid. An already existing path is accepted only if
/// [`verify_private_dir`] passes — a pre-planted wider directory is an
/// error, never silently adopted.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => {
            verify_private_dir(path)?;
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::DirBuilder::new().mode(0o700).create(path)?;
            verify_private_dir(path)
        }
        Err(error) => Err(error),
    }
}

/// Creates `path` (one level; the parent must exist) as a `0700` directory
/// owned by the current euid, refusing when anything already occupies the
/// path.
///
/// Race-free: the exclusive create and the private mode are the SAME
/// `mkdir` call — [`fs::DirBuilder::create`] fails with
/// [`io::ErrorKind::AlreadyExists`] if the path exists (including as a
/// symlink), and there is no adopt path that could take over or delete a
/// pre-existing directory. The post-create verification-failure cleanup is
/// not practically testable: the mode is set atomically by that same mkdir;
/// the empty-directory cleanup preserves the no-leak invariant regardless.
pub fn create_exclusive_private_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    if let Err(verify_error) = verify_private_dir(path) {
        let _ = fs::remove_dir(path);
        return Err(verify_error);
    }
    Ok(())
}

/// Verifies `path` is a real directory (no symlink component at the final
/// component), owned by the current euid, with mode `& 0o077 == 0` — no
/// group or other access at all. Any violation is
/// [`io::ErrorKind::PermissionDenied`] naming what failed.
pub fn verify_private_dir(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(denied("path is a symlink"));
    }
    if !metadata.is_dir() {
        return Err(denied("path is not a directory"));
    }
    let uid = rustix::process::geteuid().as_raw();
    if metadata.uid() != uid {
        return Err(denied("directory is owned by another user"));
    }
    if metadata.mode() & 0o077 != 0 {
        return Err(denied("directory is group or other accessible"));
    }
    Ok(())
}

/// `None` when only the owner (the current euid or root) can read or change
/// the regular file `file`; otherwise the command that repairs `path`. Other
/// file types (a pipe from process substitution) are not judged.
pub fn private_file_repair(file: &File, path: &Path) -> io::Result<Option<String>> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Ok(None);
    }
    let quoted = format!("'{}'", path.display().to_string().replace('\'', r"'\''"));
    let uid = rustix::process::geteuid().as_raw();
    if metadata.uid() != uid && metadata.uid() != 0 {
        return Ok(Some(format!(
            "sudo chown \"$(id -u)\" {quoted} && chmod 600 {quoted}"
        )));
    }
    Ok((metadata.mode() & 0o077 != 0).then(|| format!("chmod 600 {quoted}")))
}

fn denied(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}
