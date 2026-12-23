//! Offline logical import: verify an artifact, stage a fresh server data
//! directory, load it through the engine, validate, and publish atomically.
//! No logic lives in this module.

mod args;
mod driver;
mod error;
mod load;
mod reader;
mod stage;

pub use args::LogicalImportArgs;
/// Doc(hidden) parallel-load fault injection for integration tests only.
#[doc(hidden)]
pub use driver::import_with_parallel_fault;
/// Attempt-local, doc(hidden) commit boundary exposed solely to integration tests.
pub use driver::CommitBoundary;
pub use driver::{import, import_with_boundary, ImportReport};
pub use error::LogicalImportError;
