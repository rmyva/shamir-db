//! Small guard/refusal helpers of the db_handler request families.
//! Re-exports only.

pub(crate) mod auth_key_challenges;
pub(crate) mod auth_keys;
pub(crate) mod identity_admin;
pub(crate) mod operator;
pub(crate) mod scope_fence;

// Module-name re-exports keep `guards::backup_handlers` and friends resolving.
pub(crate) use operator::{backup_handlers, visibility_handlers};

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::live_scopes::declare_live_scopes;
