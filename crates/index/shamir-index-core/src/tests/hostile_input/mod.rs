//! Hostile-input tests for the persisted index metadata decoders
//! (task #2156; inventory entries `index_options.rs:16`,
//! `persistence.rs:192`, `persistence.rs:594`, `persistence.rs:743`,
//! `persistence.rs:752`). The generic `MetaEnvelope` lane is covered by
//! the existing envelope tests; this folder targets the typed parsers
//! on top of it. Coverage is asserted via shared oracles in
//! [`crate::tests::hostile_input`]; the GlobalAlloc in
//! `counting_alloc` is the test binary's only global allocator. Synchronous
//! CPU loops cannot be preempted by the watchdog; elapsed time is checked
//! only after each decoder returns.

pub mod case;
pub mod counting_alloc;
pub mod mutate;
pub mod persistence_hostile_tests;
pub mod rng;
pub mod tombstone_hostile_tests;
