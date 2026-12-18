//! Access-control DDL and security-gate end-to-end tests.

mod access_ddl;
#[macro_use]
mod sec1_ddl_gate_e2e;
mod sec1_ddl_gate_if_exists_e2e;

#[path = "../query_dml/changefeeds/scope_util.rs"]
mod scope_util;
