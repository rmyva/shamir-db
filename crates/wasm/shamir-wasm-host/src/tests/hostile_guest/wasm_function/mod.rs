//! Hostile-input tests for the `wasm_function` guest ABI surface
//! (`call_exec.rs` result pointer/length and result decode, the host imports).

mod import_refusal_tests;
mod mutations;
mod result_depth_tests;
mod result_extent_tests;
mod watchdog;
