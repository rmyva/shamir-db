//! Cursor lifecycle tests: CreateCursor/FetchNext/CancelCursor behavior,
//! wire quarantine, identity re-checks and the handler-side fixtures.
//! Declarations/re-exports only.

pub mod cursor_byte_budget_tests;
pub mod get_record_tests;
pub mod handler;
pub mod identity;
pub mod quarantine;
pub mod wire_pull_quarantine_tests;
