//! Detached background work and the proof that it ended.

mod background_jobs;
mod job_kind;
#[cfg(test)]
mod tests;
mod unsettled_jobs;

pub use background_jobs::{BackgroundJobs, JobGuard};
pub use job_kind::JobKind;
pub use unsettled_jobs::UnsettledJobs;
