//! Hostile-input coverage for the numeric-only native DB dispatch entrance
//! (`engine/db_handler/handler/core.rs:556`, also reached by REST/token WS).
//!
//! Seeds come from the crate's numeric request encoder (`wire_encode` of a
//! real query-builder `DbRequest::Execute`).
//! `decode_db_request` gates them before dispatch; the decode gate counts
//! only accepted requests (`decoded_request_count`).
//!
//! Watchdog note: async cases run under a two-second deadline and the deep
//! nesting case runs on a worker thread sized from the documented
//! per-level debug recursion budget (`dispatch_fuzz_tests.rs`), whose
//! completion is awaited through an external 20-second `recv_timeout`
//! watchdog, so the bound is
//! derived from the decode work; none of these deadlines can preempt a CPU
//! loop that never awaits, and the deep worker thread cannot be forcibly
//! cancelled after an expiry (disclosed at the case).
//!
//! Allocation: no counting allocator; no test binary in this crate declares
//! a `#[global_allocator]` (only `src/main.rs`, the binary, has one).

#[path = "support.rs"]
mod support;

#[path = "dispatch_fuzz_tests.rs"]
mod dispatch_fuzz_tests;
