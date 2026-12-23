pub mod algorithm;
mod classification;
pub mod follower;
pub mod lifecycle;
mod receipt_recovery;

// The other suites here need `RepoInstance`: the facade compiles `tests/`.
#[cfg(test)]
#[path = "tests/classification_tests.rs"]
mod classification_tests;

pub(crate) use algorithm::reconcile_cold_start;
