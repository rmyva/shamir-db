//! Hostile reopen tests for the logical-import retry receipt decoder
//! (`Receipt::read`, inventory row I:204). Lives under `stage` because that
//! module is private to `logical_import`. `mod.rs` re-exports only.

pub(crate) mod receipt_reopen_tests;
