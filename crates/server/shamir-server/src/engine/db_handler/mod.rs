#[path = "repo_admin/activity/mod.rs"]
mod activity;
mod config;
mod cursor_handlers;
#[path = "repo_admin/support/cursor_support.rs"]
mod cursor_support;
#[path = "repo_admin/execute.rs"]
mod execute;
#[path = "repo_admin/support/export_gate.rs"]
mod export_gate;
mod handler;
mod handlers;
#[path = "repo_admin/native_handler.rs"]
mod native_handler;
#[path = "repo_admin/operator_state.rs"]
mod operator_state;
#[path = "repo_admin/repo_audit.rs"]
mod repo_audit;
#[path = "repo_admin/support/tx_binding.rs"]
mod tx_binding;
#[path = "repo_admin/tx_handlers.rs"]
mod tx_handlers;
#[path = "repo_admin/support/wire_faults.rs"]
mod wire_faults;

#[cfg(test)]
mod tests;

// Module-name re-exports so `super::admin` / `super::subscribe_handler` /
// `super::visibility_handlers` / `super::repl_handler` keep resolving for
// sibling modules (`handler.rs`, `cursor_handlers.rs`, `repo_admin/*`)
// and for the tests under `tests/`.
#[cfg(test)]
pub(crate) use handlers::declare_live_scopes;
pub(crate) use handlers::{
    admin, scope_fence, subscribe_handler, subscribe_prevalidate, visibility_handlers,
};

pub(crate) use crate::security::user_directory::derive_scram_record_in;
pub use config::{CursorLimitsCap, NodeMode, QueryLimitsCap, SlowQueryConfig, TxLimitsCap};
pub use handler::{DbRequest, DbResponse, ShamirDbHandler};
pub(in crate::engine) use handler::{DisconnectCancel, MutationTasks};
pub(crate) use handler::{ExportActivityProjection, ExportJobActivityGuard};
pub use handlers::admin::AdminGlue;
/// Authorization-time repo dictionary snapshot reader (field-id-dictionary-delivery §5).
pub use handlers::dictionary_snapshot::{
    DictionarySnapshotService, DICTIONARY_FRAME_BUDGET, GRANT_ENVELOPE_RESERVE_BYTES,
};
pub(in crate::engine) use handlers::guards::operator::observe::ServerReads;
pub(crate) use repo_audit::CancelRefusalAudit;
#[cfg(test)]
pub(crate) use wire_faults::decided_fault_code;
pub(crate) use wire_faults::validator_refusal_response;
pub use wire_faults::{db_error_response, db_fault_label, db_fault_parts, fault_code};
