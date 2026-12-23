//! Key-admin operation builders: listing, enrollment, completion and
//! revocation of authentication keys.
//!
//! Each builder produces a standalone top-level [`DbRequest`] variant;
//! callers never hand-assemble wire values.

#![warn(missing_docs)]

mod add_auth_key;
mod begin_auth_key_enrollment;
mod list_auth_keys;
mod revoke_auth_key;

pub use add_auth_key::{add_auth_key, AddAuthKey};
pub use begin_auth_key_enrollment::{begin_auth_key_enrollment, BeginAuthKeyEnrollment};
pub use list_auth_keys::{list_auth_keys, ListAuthKeys};
pub use revoke_auth_key::{revoke_auth_key, RevokeAuthKey};

#[cfg(test)]
#[path = "tests/mod.rs"]
mod tests;
