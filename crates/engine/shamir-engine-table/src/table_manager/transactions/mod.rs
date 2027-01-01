//! Transaction staging impl blocks on `TableManager` (engine sweep T1, W4;
//! split from the former `table/table_manager_tx_ops.rs`).
//!
//! Declared as a child tree of `table_manager` in `table_manager.rs`, so
//! every file here can see `TableManager`'s private/`pub(super)` fields.

mod tx_delete;
mod tx_insert;
pub mod tx_support;
mod tx_update;
mod vector_rows;
