//! Physical removal of dropped data — module manifest.

mod claim;
mod facade;
mod pending;
mod reclaimer;
mod repo_dirs;

#[cfg(all(test, feature = "fjall"))]
mod tests;

pub(in crate::shamir_db::shamir_db) use reclaimer::Reclaimer;
pub(in crate::shamir_db) use repo_dirs::{missing_dir, repo_parts};
