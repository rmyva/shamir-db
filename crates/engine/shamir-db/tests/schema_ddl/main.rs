//! Declarative schema, DDL, index, describe and retention end-to-end tests.

mod basics;
mod create_index_validation_e2e;
mod describe_table_e2e;
mod fk;
mod retention_ddl;
mod stamping;
#[path = "../../src/wait_released.rs"]
mod wait_released;

#[path = "../query_dml/changefeeds/support/scope_util.rs"]
mod scope_util;

#[path = "fk/record_names.rs"]
mod record_names;

#[path = "../query_dml/changefeeds/support/record_util.rs"]
mod record_util;

#[path = "../rename_repo_e2e/support/admin_str.rs"]
mod admin_str;

#[path = "../rename_repo_e2e/support/admin_bool.rs"]
mod admin_bool;
