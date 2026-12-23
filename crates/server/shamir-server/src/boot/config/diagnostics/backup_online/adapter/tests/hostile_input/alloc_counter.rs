//! Compatibility shim: this module's own counting allocator was folded
//! into the crate's single lib-test `#[global_allocator]`
//! (`crate::tests::boot::config::hostile_input::alloc`) — a test binary
//! may define exactly one. Peak live bytes keep their meaning: measured
//! per thread, from thread start, sampled by a case inside its own
//! worker thread.
pub(crate) use crate::tests::boot::config::hostile_input::alloc::peak_live;
