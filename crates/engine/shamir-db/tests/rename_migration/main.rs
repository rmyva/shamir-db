//! Rename, migration and parity-matrix end-to-end tests.

#[path = "../rename_repo_e2e/row_util.rs"]
pub mod row_util;
#[path = "../rename_repo_e2e/scope_util.rs"]
pub mod scope_util;
#[path = "../../src/wait_released.rs"]
mod wait_released;

#[path = "../rename_repo_e2e/support/admin_bool.rs"]
pub mod admin_bool;
#[path = "../rename_repo_e2e/support/admin_str.rs"]
pub mod admin_str;

mod migrations;
mod parity_matrix_gap_tests;
mod renames;
