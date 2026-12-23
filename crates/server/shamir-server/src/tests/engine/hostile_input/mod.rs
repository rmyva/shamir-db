//! Hostile reopen tests for the wire-tables registry (inventory row
//! I:211) and the server metadata value decoder (inventory row I:274).
//! `mod.rs` re-exports only.

mod entry_dispatch;
pub(crate) mod server_meta_reopen_tests;
pub(crate) mod tables_registry_reopen_tests;
