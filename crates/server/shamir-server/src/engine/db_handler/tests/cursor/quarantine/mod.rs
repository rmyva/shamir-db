//! Quarantine test group, split by topic: cursor lifecycle, read-refusal
//! uniformity, and the parked point read. Declarations/re-exports only;
//! fixtures live in `common`.

pub mod common;
pub mod cursor_quarantine_tests;
pub mod get_record_budget_tests;
pub mod get_record_park_tests;
pub mod read_refusal_tests;
