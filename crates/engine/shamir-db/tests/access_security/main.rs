//! Access-control DDL and security-gate end-to-end tests.

mod access_ddl;
mod function_rights;
mod read_right;
#[macro_use]
mod sec1_ddl_gate_e2e;
mod sec1_ddl_gate_if_exists_e2e;

#[path = "../query_dml/changefeeds/support/scope_util.rs"]
mod scope_util;

#[path = "../rename_repo_e2e/support/admin_i64.rs"]
mod admin_i64;
