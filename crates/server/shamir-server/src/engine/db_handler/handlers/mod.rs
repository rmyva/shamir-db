//! Thin grouping layer for the db_handler request-family modules:
//! admin glue, replication (pull/repl) handling, subscribe handling and
//! visibility handling. Re-exports only; the public API is re-exported
//! from `crate::db_handler`.

pub(crate) mod admin;
pub(crate) mod dictionary_snapshot;
pub(crate) mod guards;
pub(crate) mod repl_handler;
pub(crate) mod subscribe_handler;
pub(crate) mod subscribe_prevalidate;

// Module-name re-exports keep `handlers::backup_handlers` / `handlers::visibility_handlers` resolving.
#[cfg(test)]
pub(crate) use guards::declare_live_scopes;
pub(crate) use guards::{backup_handlers, scope_fence, visibility_handlers};
