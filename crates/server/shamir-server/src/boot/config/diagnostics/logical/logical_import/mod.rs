//! Offline logical import: verify an artifact, stage a fresh server data
//! directory, load it through the engine, validate, and publish atomically.
//! No logic lives in this module.

mod args;
mod driver;
mod error;
mod load;
mod reader;
mod stage;
#[cfg(test)]
mod tests;

pub use args::LogicalImportArgs;
/// Doc(hidden) failure-only diagnostic for CI budget tests: the import
/// phase the driver last began and has not completed, so a killed run can
/// name the phase that was running.
#[doc(hidden)]
pub use driver::active_import_phase;
/// Doc(hidden) parallel-load fault injection for integration tests only.
#[doc(hidden)]
pub use driver::import_with_parallel_fault;
/// Doc(hidden) failure-only diagnostic for CI budget tests: the slowest
/// completed internal phase of the current import attempt (name, elapsed
/// ms), reset when a new attempt's preflight begins.
#[doc(hidden)]
pub use driver::slowest_import_phase;
/// Attempt-local, doc(hidden) commit boundary exposed solely to integration tests.
pub use driver::CommitBoundary;
pub use driver::{import, import_with_boundary, ImportReport};
/// Doc(hidden) late-artifact-replacement seam for deterministic integration
/// tests: the import must refuse an artifact swapped in after the input
/// re-verification, on the first import and on the retry path alike.
#[doc(hidden)]
pub use driver::{import_with_late_replace, LateArtifactReplace};
pub use error::LogicalImportError;
#[cfg(test)]
pub(crate) use load::preflight::preflight_between_passes_for_test;
