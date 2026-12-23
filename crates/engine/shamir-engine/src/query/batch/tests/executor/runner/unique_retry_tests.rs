//! Manifest shim: `runner/mod.rs` declares `pub mod unique_retry_tests;`.
//! The former single-file module was split topically into the sibling
//! `unique_retry/` directory (see `unique_retry/mod.rs` for the topical
//! file map). This file forwards to it; declarations only.

#[path = "unique_retry/mod.rs"]
mod unique_retry;
