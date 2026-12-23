//! Requests written with field names.

mod batch;
mod cursor;
mod execute;
mod learn;
mod scopes;
#[cfg(test)]
mod tests;

pub use batch::{NamedBatch, NamedReply};
pub use scopes::{NameScopes, NamedBuildError};
