//! Declarative schema, DDL, index, describe and retention end-to-end tests.

mod basics;
mod create_index_validation_e2e;
mod describe_table_e2e;
mod fk;
mod retention_ddl;
mod stamping;

#[path = "../query_dml/changefeeds/scope_util.rs"]
mod scope_util;

#[path = "fk/record_names.rs"]
mod record_names;

#[path = "../query_dml/changefeeds/record_util.rs"]
mod record_util;
