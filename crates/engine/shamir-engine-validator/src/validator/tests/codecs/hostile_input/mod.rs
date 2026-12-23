//! Hostile-input tests for the validator codec boundary.
//!
//! Byte inputs are only produced from `Validation` seeds via
//! `validation_to_query_value` + `QueryValue::to_bytes`; structural
//! mutations are located by parsing the real encoded MessagePack headers.
//! `mutation_tests` also carries the wrong-kind substitution matrix
//! (every `QueryValue` kind into every semantic value slot). Every
//! hostile case runs on a 2-second watchdog worker with a 32 MiB stack;
//! see [`harness`] for watchdog semantics, failure reporting and
//! allocation-finding documentation. `control_tests` holds accepted-seed
//! controls; its per-variant round-trip assertions also run under the
//! watchdog.
pub mod control_tests;
pub mod harness;
pub mod mutation_tests;
pub mod nested_tests;
pub mod structural_tests;
