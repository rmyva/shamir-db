//! Opening a source through directory handles, following no link.

mod open;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

pub use open::open_source_file;
pub(crate) use open::{list_strict, open_strict, resolve_source, EntryKind, OutputDir};
