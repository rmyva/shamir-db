use std::io;
use std::path::Path;

pub(super) fn create_backup_destination_root(path: &Path) -> io::Result<()> {
    shamir_private_dir::create_private_dir_all(path)
}
