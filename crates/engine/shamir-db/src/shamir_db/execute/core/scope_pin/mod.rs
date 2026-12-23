//! What a request's names are bound to: its scope table to live repositories,
//! its table names to the registrations authorized. Re-exports only.

mod name_pins;
mod pinned_repos;

pub(crate) use name_pins::{NameHeld, NamePins};
pub(crate) use pinned_repos::PinnedRepos;

#[cfg(test)]
mod tests;
