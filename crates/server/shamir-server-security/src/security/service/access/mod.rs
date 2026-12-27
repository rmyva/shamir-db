//! Who may access the installed files, and how their paths compare.

mod access_check;
mod paths;

#[cfg(windows)]
pub use access_check::windows_objection;
pub use access_check::{chain, check_install_paths, unix_objection, Role};
pub(super) use paths::{contained_by, same_path};
