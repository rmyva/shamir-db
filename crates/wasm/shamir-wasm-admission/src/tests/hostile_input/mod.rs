//! Hostile-input deterministic tests for the module admission pipeline
//! (task #2132, stage D): every case is derived from crate fixtures or
//! computed from named parts, guarded against panic and hang.

pub mod builder;
pub mod malformed_tests;
pub mod mutation_tests;
pub mod runner;
