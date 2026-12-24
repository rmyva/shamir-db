//! Creation of the data directory. It holds the private key of the server, the
//! keys of the audit log and the data itself, so it is for its owner alone.

use std::fs::DirBuilder;
use std::io;
use std::path::Path;

#[cfg(test)]
#[path = "tests/data_dir_tests.rs"]
mod tests;

/// Create `path` with its missing parents, open to the owner only (Unix; on
/// Windows the access list of the parent applies). An existing directory keeps
/// its mode, because an operator may have chosen it; one that others can enter
/// is named in the log.
pub(in crate::engine::server) fn ensure(path: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)?;
    #[cfg(unix)]
    {
        let metadata = std::fs::metadata(path)?;
        let mode = std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o777;
        if mode & 0o077 != 0 {
            tracing::warn!(
                path = %path.display(),
                mode = format_args!("{mode:o}"),
                "other accounts can open the data directory; `chmod 700` closes it"
            );
        }
    }
    Ok(())
}
