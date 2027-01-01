//! Unit tests for the load module. Manifest only — no logic.
//!
//! The admission-decision tests live in `batch_admission_tests`; the
//! reserved-name admission tests live in `admission_tests`; the parallel-load
//! chunk/order tests live in `parallel_tests`; the dump form of a table's
//! buffer configuration in `buffer_settings_tests`; the driver's active-phase
//! register (moved out of `driver.rs`) in `phase_register_tests`; what a
//! repetition and the stage check read and release in `retry`.

pub mod admission_tests;
pub mod batch_admission_tests;
pub mod buffer_settings_tests;
pub mod parallel_tests;
pub mod phase_register_tests;
pub mod retry;
