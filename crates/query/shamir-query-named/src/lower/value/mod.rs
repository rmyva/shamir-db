//! Field names, filters with their values, and the data of records.

mod data;
mod fields;
mod filter_value;
mod query_path;
mod target;

pub(super) use target::Target;
#[cfg(test)]
pub(crate) use target::TARGET_READS;
