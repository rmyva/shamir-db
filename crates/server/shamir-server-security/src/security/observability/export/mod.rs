//! Per-area exporters of the metrics design (storage, functions,
//! replication). `mod.rs` re-exports only.

pub(crate) mod activity;
pub(crate) mod engine;
pub(crate) mod functions;
pub(crate) mod index_interner;
pub mod replication;
mod storage;

pub(crate) use activity::transactions::{
    record_transactions_metrics, register_transactions_metrics,
};
pub(crate) use engine::{record_engine_metrics, register_engine_metrics};
pub(crate) use index_interner::{
    record_process_budget_metrics, register_index_interner_metrics, sample_index_interner_metrics,
    with_index_entries,
};
pub(crate) use storage::{
    record_read_cache_metrics, record_storage_metrics, register_storage_metrics,
};
