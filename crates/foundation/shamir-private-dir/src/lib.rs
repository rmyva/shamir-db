//! Owner-private directory primitive shared by the wasm compile cache and
//! the Named-Pipe IPC transport (DEC-3 Q5-c).
//!
//! [`private_file_repair`] judges a secret file (the shell's login key): no
//! other account may read or change it. Windows additionally tolerates
//! SYSTEM and Administrators, as OpenSSH does.
//!
//! [`create_secret_file`] writes a new file only its owner can read.
//!
//! On Windows, [`path_access`] / [`handle_access`] read an owner and an access
//! list as plain data; other crates judge them without FFI of their own.
//!
//! [`create_private_dir`] creates a directory that only the current OS
//! account can access; [`verify_private_dir`] re-checks an existing path at
//! every open: it must be a real directory (never a symlink / reparse
//! point), owned by the current user, with no access for anyone else
//! (Unix: mode `0700`; Windows: protected DACL with exactly one
//! full-access ACE for the current user SID). A tampered cache entry is
//! executable code, so the directory is verified at every open, not only
//! at creation.
//!
//! Platform parity is "the OS account this process runs as": on Unix the
//! euid, on Windows the current process token's user SID (not the logon
//! SID and not `OWNER RIGHTS` — a service account has no stable logon SID
//! across restarts, so the user SID is the stable anchor).
//!
//! This crate is the ONLY place for the `unsafe` Windows FFI of this
//! feature; the module holding it is `#[cfg(windows)]` and every `unsafe`
//! block carries a `// SAFETY:` comment. All public APIs are safe.

use std::fs;
use std::io;
use std::path::Path;

mod secret_file;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

pub use secret_file::create_secret_file;
#[cfg(unix)]
pub use unix::{
    create_exclusive_private_dir, create_private_dir, private_file_repair, verify_private_dir,
};
#[cfg(windows)]
pub use windows::{
    create_exclusive_private_dir, create_private_dir, current_user, handle_access, path_access,
    private_file_repair, verify_private_dir, AccessEntry, EntryKind, ObjectAccess,
    OwnerOnlySecurityDescriptor,
};

/// Creates all missing directories in `path` as owner-private directories.
/// Existing ancestors are preserved (including their permissions); a symlink
/// ancestor is resolved before creation, and every newly created component is
/// exclusively created and verified.
pub fn create_private_dir_all(path: &Path) -> io::Result<()> {
    let mut missing = Vec::new();
    let mut current = path;
    loop {
        match fs::symlink_metadata(current) {
            Ok(_) => {
                let canonical = current.canonicalize()?;
                if !canonical.is_dir() {
                    return Err(io::Error::new(
                        io::ErrorKind::NotADirectory,
                        "destination parent is not a directory",
                    ));
                }
                let mut next = canonical;
                for component in missing.iter().rev() {
                    next.push(component);
                    match create_exclusive_private_dir(&next) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                            verify_private_dir(&next)?;
                        }
                        Err(error) => return Err(error),
                    }
                }
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let name = current.file_name().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "destination has no existing parent",
                    )
                })?;
                missing.push(name.to_os_string());
                current = current.parent().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "destination has no existing parent",
                    )
                })?;
                if current.as_os_str().is_empty() {
                    current = Path::new(".");
                }
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests;
