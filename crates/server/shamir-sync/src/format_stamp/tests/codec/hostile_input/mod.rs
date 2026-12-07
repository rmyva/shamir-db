//! Hostile-input tests for the format stamp and migration journal (task 2151).
//!
//! Seeds come only from this crate's own producers (`codec::encode`,
//! `JournalWriter` / `JournalRecord`); oracles are typed refusals or
//! decoded-value equality; every case runs under a 2-second watchdog. The
//! manifest only re-exports the modules; the watchdog and the test-only
//! counting allocator live in [`watch`].

pub mod frame_util;
pub mod inspect_cases;
pub mod journal_cases;
pub mod rng;
pub mod stamp_cases;
pub mod watch;
