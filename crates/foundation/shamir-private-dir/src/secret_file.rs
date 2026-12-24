//! Creation of a file that holds a secret.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// Creates `path` with `contents`, on disk when this returns. On Unix the file
/// has mode `0600` from its first moment; on Windows it takes the access list
/// of its directory.
///
/// An existing path is an error, a symlink included. A failed write leaves no
/// file behind.
pub fn create_secret_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path)?;
    let written = file.write_all(contents).and_then(|()| file.sync_all());
    if written.is_err() {
        drop(file);
        let _ = fs::remove_file(path);
    }
    written
}
