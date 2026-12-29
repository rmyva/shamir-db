mod offline;
pub mod online;
pub mod restore;
mod snapshot_lease;
pub(crate) use offline::{open_plain_snapshot_file, open_strict, resolve_source};
pub(crate) use snapshot_lease::{create_private_dir, create_snapshot_dir};

pub use offline::*;
pub use restore::*;
