//! Test-only support module for the write-path tests.
//!
//! Declaration + re-exports only — helper definitions live in sibling
//! modules (see `dict_scope.rs`).

mod dict_scope;

pub(crate) use dict_scope::{dict_scope, touch_id};
