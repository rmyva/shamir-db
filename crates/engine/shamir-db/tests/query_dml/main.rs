//! Query/DML, changefeed, CAS, temporal and admin-query end-to-end tests.

mod cas_sequenced_e2e;
mod changefeeds;
mod enforcement_dml_e2e;
mod query_admin;
mod query_buffer_config;
mod query_index2;

#[path = "changefeeds/scope_util.rs"]
mod scope_util;
