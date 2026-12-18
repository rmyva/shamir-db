//! Function engine, stored procedure, validator and delegation
//! end-to-end tests.

mod facade;
mod gateway;
mod lifecycle;
mod native_stored_call;
mod stored_proc_e2e;
mod validators;

#[path = "../query_dml/changefeeds/scope_util.rs"]
mod scope_util;

#[path = "../query_dml/changefeeds/record_util.rs"]
mod record_util;
