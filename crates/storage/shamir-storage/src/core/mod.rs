//! Manifest for `core` — shared error and types modules.

pub mod durable_dir;
pub mod error;
pub mod range_split;
pub mod rejected_fault;
pub mod types;

#[cfg(test)]
mod tests;
