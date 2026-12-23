//! Manifest for the directory hostile-update test suites. `fixture` is
//! `pub(crate)` (test-only tree, declared under a `#[cfg(test)] mod`) so
//! the sibling `directory_admin::hostile_input` lane can share it without
//! widening any production item.
pub(crate) mod fixture;
mod update_tests;
