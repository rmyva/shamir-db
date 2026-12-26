//! Creation of the data directory. It holds the private key of the server, the
//! keys of the audit log and the data itself, so it is for its owner alone.

use std::fs::DirBuilder;
use std::io;
use std::path::Path;

use shamir_db::storage::durable_dir::{create_dir_all_synced, open_dir_synced_with, sync_dir};

/// The fjall folders the server opens directly under the data directory.
const SERVER_STORES: [&str; 3] = ["server_meta", "users", "audit_checkpoint"];

#[cfg(test)]
#[path = "tests/data_dir_tests.rs"]
mod tests;

/// Create `path` with its missing parents, open to the owner only (Unix; on
/// Windows the access list of the parent applies). An existing directory keeps
/// its mode, because an operator may have chosen it; one that others can enter
/// is named in the log.
pub(in crate::engine::server) fn ensure(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    let builder = {
        let mut builder = DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
    };
    #[cfg(not(unix))]
    let builder = DirBuilder::new();
    open_dir_synced_with(path, &builder)?;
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

/// Create the folders of [`SERVER_STORES`] before fjall does, which would not
/// sync `data_dir` for them.
pub(in crate::engine::server) fn create_stores(data_dir: &Path) -> io::Result<()> {
    for name in SERVER_STORES {
        create_dir_all_synced(&data_dir.join(name))?;
    }
    Ok(())
}

/// Once the stores are open, at every start: their entries in `data_dir` and
/// the folders of their keyspaces, which fjall does not sync. A crash may have
/// left either unsynced.
pub(in crate::engine::server) fn sync_stores(data_dir: &Path) -> io::Result<()> {
    sync_dir(data_dir)?;
    SERVER_STORES
        .iter()
        .try_for_each(|name| sync_dir(&data_dir.join(name).join("keyspaces")))
}
