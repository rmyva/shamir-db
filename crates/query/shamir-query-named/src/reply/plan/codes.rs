//! The refusals that pass. What the code of a refusal proves is told by the rule
//! this crate shares with the clients (`shamir_query_types::batch::refusal`).

use shamir_query_types::wire::WireFaultCode as Code;

/// The same request can succeed later, and nothing else has to be done for it.
/// The clients count the codes of a node that only reads, too: there the leader
/// takes the same request.
pub(super) const RETRYABLE: &[Code] = &[
    Code::LockTimeout,
    Code::TxConflict,
    Code::WalRetentionExceeded,
    Code::ServerBusy,
    Code::OnlineExportScopeUnavailable,
    Code::IndexDrainInProgress,
    Code::SchemaMigrationInProgress,
    Code::TxHandleConflict,
    Code::CursorIdConflict,
    Code::TableRenameInProgress,
];

/// Whether a request that was refused with `code` before it ran can succeed
/// later, with nothing else done for it.
pub fn passes_later(code: Code) -> bool {
    RETRYABLE.contains(&code)
}
