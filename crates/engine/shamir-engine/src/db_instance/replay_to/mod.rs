//! Strict cold replay of a bounded WAL over an offline repository copy.

mod api;
mod open;
mod scope;
mod staging;

pub use api::{
    replay_to, replay_to_with_journal_from, ReplayReport, ReplayToError, ReplayToOpCounters,
};
pub(crate) use scope::retired_names;
pub use scope::{DroppedTable, ReplayScope, ReplayScopeError};
pub use staging::preflight_journal;

#[cfg(test)]
mod tests;
