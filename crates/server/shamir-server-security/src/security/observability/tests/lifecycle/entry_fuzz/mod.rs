//! Hostile-input coverage for the observability HTTP entrance
//! (`src/security/observability/mod.rs:363` `spawn_with_byte_budget`,
//! router `:618-628`) (#2188).
//!
//! The producer is the real service: the fixture spawns the listener with
//! `spawn_with_byte_budget` over a `TempDir`-backed `ShamirDb` (the same
//! shape as the sibling `handle_tests`), and every case is written by a
//! normal raw TCP writer. Caps cited: axum/hyper head limits are the
//! framework defaults; the route set is fixed (`/healthz`, `/readyz`,
//! `/metrics`, `/info`, `mod.rs:617-623`).
//!
//! Watchdog note: each case runs under a two-second read/write deadline,
//! but a timeout cannot preempt a CPU loop that never awaits; every loop
//! here is bounded by construction.
//!
//! Allocation: no counting allocator; this binary has no
//! `#[global_allocator]` and none may be added.

#[path = "prng.rs"]
mod prng;

#[path = "support.rs"]
mod support;

#[path = "entry_fuzz_tests.rs"]
mod entry_fuzz_tests;
