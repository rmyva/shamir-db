//! Wire-code mapping for failed implicit-batch commits
//! (`receipts::commit::receipt_error_code` → `BatchError::QueryError.code`).

use crate::query::batch::receipts::commit::receipt_error_code;
use crate::tx::CommitError;
use shamir_storage::error::DbError;

#[test]
fn rv_types_2eb39dfd_receipt_storage_error_preserves_wire_code() {
    let error = DbError::InternerQuotaExceeded {
        repo: "repo-17".to_string(),
        kind: shamir_types::core::interner::InternerQuotaKind::Names,
        limit: 7,
    };
    assert_eq!(
        receipt_error_code(&CommitError::Storage(error)),
        Some("interner_quota_exceeded"),
    );
}

/// S5c-X: commit admission refusal under `on_wal_retention_exceeded:
/// refuse_writes` must carry the stable wire code `wal_retention_exceeded`
/// (same vocabulary as the interactive `TxError` mapping in
/// `tx/commit.rs::into_transaction_info`). The refusal is retryable: it
/// clears by itself once the drainer truncates the retained sealed WAL back
/// under `durability.wal_retention_max_bytes`.
#[test]
fn wal_retention_exceeded_maps_to_stable_wire_code() {
    assert_eq!(
        receipt_error_code(&CommitError::WalRetentionExceeded),
        Some("wal_retention_exceeded"),
    );
}

/// The neighbouring WAL gate keeps its existing code; the two codes must not
/// collapse into one (reopen = reconcile first, no blind retry; retention =
/// transient admission refusal).
#[test]
fn wal_requires_reopen_keeps_its_own_wire_code() {
    assert_eq!(
        receipt_error_code(&CommitError::WalRequiresReopen),
        Some("wal_requires_reopen"),
    );
}

/// Strict durability oracle: a commit that PUBLISHED but failed its synced
/// WAL flush must surface the stable `wal_durability` wire code (the
/// version is live; only the durability handshake failed). The mapping
/// must never collapse durability into the generic storage vocabulary.
#[test]
fn wal_durability_maps_to_its_own_wire_code() {
    assert_eq!(
        receipt_error_code(&CommitError::WalDurability {
            commit_version: 7,
            materialization: crate::tx::tx_outcome::MaterializationState::Complete,
            visibility: shamir_query_types::batch::VisibilityState::Visible,
        }),
        Some("wal_durability"),
    );
}

/// Strict tx-conflict code oracles: SSI read-set, phantom and wound-wait
/// aborts are retryable `tx_conflict` (client retry vocabulary), while a
/// commit-time CAS failure is `version_conflict` (NOT `tx_conflict`) so
/// both CAS failure timings map to one retry path. None may surface as
/// the generic `Internal`.
#[test]
fn tx_conflicts_map_to_their_stable_wire_codes() {
    assert_eq!(
        receipt_error_code(&CommitError::SsiConflict { key: "k".into() }),
        Some("tx_conflict"),
    );
    assert_eq!(
        receipt_error_code(&CommitError::PhantomConflict { dep: "p".into() }),
        Some("tx_conflict"),
    );
    assert_eq!(
        receipt_error_code(&CommitError::Wounded { tx_version: 3 }),
        Some("tx_conflict"),
    );
    assert_eq!(
        receipt_error_code(&CommitError::CasConflict {
            key: "k".into(),
            expected: 4,
            found: 5,
        }),
        Some("version_conflict"),
    );
}
