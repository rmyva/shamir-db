//! Shared helpers of the hostile reopen tests: counting-allocation probe,
//! fixed-seed PRNG and the per-case watchdog. `mod.rs` re-exports only.

pub(crate) mod alloc;
pub(crate) mod prng;
pub(crate) mod watchdog;
