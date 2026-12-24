//! Function engine, stored procedure, validator and delegation
//! end-to-end tests.

mod facade;
mod gateway;
mod lifecycle;
mod native_stored_call;
mod stored_proc_e2e;
mod validators;
#[path = "../../src/wait_released.rs"]
mod wait_released;

#[path = "../query_dml/changefeeds/support/scope_util.rs"]
mod scope_util;

#[path = "../query_dml/changefeeds/support/record_util.rs"]
mod record_util;

#[path = "../rename_repo_e2e/row_util.rs"]
mod row_util;

#[path = "../rename_repo_e2e/support/row_field_util.rs"]
mod row_field_util;
