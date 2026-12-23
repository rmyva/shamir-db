//! Tests for transactional batch execution (SI happy path, TxOutcome mapping).

use std::rc::Rc;

use futures::StreamExt;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::write::{self, doc, LocalFieldDictionary};
use shamir_query_types::batch::{
    LimitKind, TransactionAbortReason, TransactionInfo, TransactionStatus,
};
use shamir_query_types::read::FieldId;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_types::access::Actor;
use shamir_types::core::interner::TouchInd;

use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::batch::query_runner::{
    commit_error_transaction_info, plan_abort_reason, transactional_body_outcome_error,
};
use crate::query::batch::BatchError;
use crate::tx::tx_outcome::MaterializationState;

use super::super::common::TxTestResolver;
use crate::query::batch::tests::executor::common::test_repo_scope;

// ── field-id dictionary scope ───────────────────────────────────────

/// Builds a per-repo `LocalFieldDictionary` from the REAL `users` table
/// interner: touches/persists only the `name` spelling the test writes and
/// publishes its interner key id as the `FieldId` scope.
async fn users_interner_scope(repo: &crate::repo::RepoInstance) -> Rc<LocalFieldDictionary> {
    let tbl = repo.get_table("users").await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    let id = match interner.touch_ind("name").unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    };
    dict.touch("name", FieldId::new(id).expect("interner ids are nonzero"))
        .expect("valid field id");
    tbl.interner().persist().await.unwrap();
    Rc::new(dict)
}

// ============================================================================
// execute_batch — transactional SI happy path
// ============================================================================

#[tokio::test]
async fn execute_batch_transactional_si_happy_path() {
    let factory = crate::repo::repo_types::BoxRepoFactory::in_memory();
    let repo = crate::repo::RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![crate::table::TableConfig::new("users")],
    )
    .await
    .unwrap();

    let scope = users_interner_scope(&repo).await;

    let resolver = TxTestResolver { repo: repo.clone() };
    let wire_scope = test_repo_scope(&repo, "main").await;

    let mut b = Batch::new();
    b.id(1);
    b.transactional();
    b.try_insert(
        "ins",
        write::insert("users")
            .row(doc().set("name", "alice").unwrap())
            .row(doc().set("name", "bob").unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let request = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let response = execute_batch(&request, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let info = response.transaction.expect("transaction info present");
    assert_eq!(info.status, TransactionStatus::Committed);
    assert!(info.tx_id > 0);
    assert!(info.commit_version.unwrap_or(0) > 0);
    // Happy path: projections applied inline (`MaterializationState::Complete`)
    // is threaded to the client as materialized=true.
    assert!(
        info.materialized,
        "inline-materialized commit must report materialized=true"
    );

    // Outside the tx, observer reads see the committed records.
    let tbl = repo.get_table("users").await.unwrap();
    let stream = tbl.list_stream(64);
    futures::pin_mut!(stream);
    let mut count = 0usize;
    while let Some(batch) = stream.next().await {
        count += batch.unwrap().len();
    }
    assert_eq!(count, 2, "outside observer must see 2 committed records");
}

// ============================================================================
// A1 — executor maps the commit's MaterializationState to TransactionInfo.
//
// The happy path above proves the `Complete` case end-to-end through a real
// `commit_tx`. A `Deferred` outcome only arises when a projection sub-phase
// fails AFTER the commit point — that fault-injection seam lives in
// `tx::commit::materialize`, which this agent does not own. So we pin the
// executor's mapping (`outcome.materialized()` → `TransactionInfo::committed`)
// directly against a hand-built `TxOutcome` for both states.
// ============================================================================

/// The mapping the executor performs at the commit-success arm of
/// `execute_transactional` (executor.rs). Kept in lock-step with the
/// production call site.
fn map_outcome_to_info(
    outcome: &crate::tx::TxOutcome,
) -> shamir_query_types::batch::TransactionInfo {
    shamir_query_types::batch::TransactionInfo::committed(
        outcome.tx_id,
        outcome.snapshot_version,
        outcome.commit_version,
        outcome.materialized(),
    )
    .with_visibility(outcome.visibility)
}

#[test]
fn published_durability_error_maps_to_committed_metadata() {
    for materialization in [
        crate::tx::tx_outcome::MaterializationState::Complete,
        crate::tx::tx_outcome::MaterializationState::Deferred,
    ] {
        for visibility in [
            shamir_query_types::batch::VisibilityState::Visible,
            shamir_query_types::batch::VisibilityState::Pending {
                visible_through: 100,
                blocking_version: 101,
                reason: shamir_query_types::batch::VisibilityPendingReason::Timeout,
            },
        ] {
            let error = crate::tx::CommitError::WalDurability {
                commit_version: 107,
                materialization,
                visibility,
            };
            // Production helper: a default-visible mapping would lose pending.
            let info = error.into_transaction_info(11, 100);
            assert_eq!(info.status, TransactionStatus::Committed);
            assert_eq!(info.tx_id, 11);
            assert_eq!(info.snapshot_version, Some(100));
            assert_eq!(info.commit_version, Some(107));
            assert_eq!(info.reason, None);
            // `committed_with_error` publishes the commit error as the typed
            // registered durability wire fault.
            assert_eq!(
                info.error,
                Some(WireFault::code(WireFaultCode::WalDurability)),
                "wal_durability must be published as the typed commit error"
            );
            assert_eq!(info.visibility, Some(visibility));
            assert_eq!(
                info.materialized,
                materialization == crate::tx::tx_outcome::MaterializationState::Complete,
            );
        }
    }
    let info = crate::tx::CommitError::WalRequiresReopen.into_transaction_info(12, 100);
    assert_eq!(info.status, TransactionStatus::Aborted);
    // The abort `reason` is typed as a `WireFault` carrying the
    // classification set by `TransactionInfo::aborted`; the stable
    // `wal_requires_reopen` code survives in `abort_code`.
    assert_eq!(
        info.reason,
        Some(WireFault::code(WireFaultCode::WalRequiresReopen)),
        "aborted outcome must carry the aborted-outcome wire fault reason"
    );
    assert_eq!(
        info.abort_code,
        Some(WireFaultCode::WalRequiresReopen as u64),
        "wal_requires_reopen has a stable code and must publish abort_code"
    );
    assert_eq!(info.error, None);
    assert_eq!(info.commit_version, None);
    assert_eq!(info.snapshot_version, None);
}

#[test]
fn rv_types_2eb39dfd_interner_quota_storage_error_keeps_typed_abort_reason() {
    let error =
        crate::tx::CommitError::Storage(shamir_storage::error::DbError::InternerQuotaExceeded {
            repo: "repo-17".to_string(),
            kind: shamir_types::core::interner::InternerQuotaKind::Names,
            limit: 7,
        });
    let info = commit_error_transaction_info(error, 13, 100);
    assert_eq!(info.status, TransactionStatus::Aborted);
    // The dedicated interner-quota code exists in the closed namespace and
    // must survive instead of collapsing into `Internal`.
    assert_eq!(
        info.abort_reason(),
        Some(TransactionAbortReason::InternerQuotaExceeded)
    );
    assert_eq!(
        info.reason,
        Some(WireFault::code(WireFaultCode::InternerQuotaExceeded)),
        "aborted outcome must carry the typed interner-quota fault"
    );
    assert_eq!(
        info.abort_code,
        Some(WireFaultCode::InternerQuotaExceeded as u64),
        "interner quota aborts expose their dedicated numeric code through abort_code"
    );
}

#[test]
fn uncoded_storage_abort_has_no_abort_code() {
    let info = crate::tx::CommitError::Storage(shamir_storage::error::DbError::Validation(
        "invalid value".into(),
    ))
    .into_transaction_info(14, 100);
    assert_eq!(info.status, TransactionStatus::Aborted);
    // Uncoded (commit-time validation) storage aborts carry the typed
    // `validation` fault in `reason`; `abort_code` mirrors its code.
    assert_eq!(
        info.reason,
        Some(WireFault::code(WireFaultCode::Validation)),
        "aborted outcome must carry the aborted-outcome wire fault reason"
    );
    assert_eq!(info.abort_code, Some(WireFaultCode::Validation as u64));
}

#[test]
fn deferred_outcome_maps_to_materialized_false() {
    let complete = crate::tx::TxOutcome {
        tx_id: 11,
        snapshot_version: 100,
        commit_version: 101,
        materialization: MaterializationState::Complete,
        visibility: shamir_query_types::batch::VisibilityState::Visible,
        background: None,
    };
    let deferred = crate::tx::TxOutcome {
        tx_id: 12,
        snapshot_version: 100,
        commit_version: 102,
        materialization: MaterializationState::Deferred,
        visibility: shamir_query_types::batch::VisibilityState::Visible,
        background: None,
    };

    let complete_info = map_outcome_to_info(&complete);
    assert!(complete_info.is_committed());
    assert!(
        complete_info.materialized,
        "Complete must map to materialized=true"
    );

    let deferred_info = map_outcome_to_info(&deferred);
    assert!(
        deferred_info.is_committed(),
        "a deferred commit is still COMMITTED, not aborted"
    );
    assert!(
        !deferred_info.materialized,
        "Deferred must map to materialized=false"
    );
}

// RV-WAL-3B29232E: an indeterminate WAL outcome maps to status
// "indeterminate" with the ATTEMPTED commit_version and the
// `wal_outcome_unknown` error — no success claim, never aborted.
#[test]
fn rv_wal_3b29232e_unknown_outcome_is_indeterminate_not_aborted() {
    let info = crate::tx::CommitError::WalOutcomeUnknown {
        commit_version: 107,
    }
    .into_transaction_info(12, 100);
    assert_eq!(info.status, TransactionStatus::Indeterminate);
    assert_eq!(info.reason, None);
    assert_eq!(info.commit_version, Some(107));
    assert_eq!(info.snapshot_version, Some(100));
    assert_eq!(info.visibility, None);
    assert_eq!(
        info.error,
        Some(WireFault::code(WireFaultCode::WalOutcomeUnknown)),
        "indeterminate outcome must carry the typed wal_outcome_unknown fault"
    );
    assert_eq!(info.validate(), Ok(()));
    assert!(!info.is_committed());
    assert!(info.is_indeterminate());
}

#[test]
fn plan_abort_reason_keeps_every_stable_classification() {
    let coded = [
        ("skip_aborted", TransactionAbortReason::SkipAborted),
        ("fk_restrict", TransactionAbortReason::FkViolation),
        ("fk_actions", TransactionAbortReason::FkViolation),
        ("fk_on_update", TransactionAbortReason::FkViolation),
        (
            "call_in_tx_not_supported",
            TransactionAbortReason::CallInTxNotSupported,
        ),
        (
            "nested_tx_not_supported",
            TransactionAbortReason::CallInTxNotSupported,
        ),
        ("unique_violation", TransactionAbortReason::UniqueViolation),
        ("unbound_param", TransactionAbortReason::UnboundParam),
        ("access_denied", TransactionAbortReason::AccessDenied),
        ("wal_durability", TransactionAbortReason::WalDurability),
        (
            "wal_retention_exceeded",
            TransactionAbortReason::WalRetentionExceeded,
        ),
        (
            "commit_admission_refused",
            TransactionAbortReason::CommitAdmissionRefused,
        ),
        (
            "wal_requires_reopen",
            TransactionAbortReason::WalRequiresReopen,
        ),
        (
            "repo_requires_reopen",
            TransactionAbortReason::WalRequiresReopen,
        ),
        (
            "wal_outcome_unknown",
            TransactionAbortReason::WalOutcomeUnknown,
        ),
        ("version_conflict", TransactionAbortReason::VersionConflict),
        ("tx_conflict", TransactionAbortReason::TxConflict),
        ("cancelled", TransactionAbortReason::Cancelled),
        ("table_migrating", TransactionAbortReason::MigrationFrozen),
        ("tx_expired", TransactionAbortReason::TxExpired),
        (
            "as_of_future_version",
            TransactionAbortReason::AsOfFutureVersion,
        ),
        (
            "as_of_reopen_required",
            TransactionAbortReason::AsOfReopenRequired,
        ),
        (
            "visibility_future_version",
            TransactionAbortReason::VisibilityFutureVersion,
        ),
        (
            "visibility_wait_invalid",
            TransactionAbortReason::VisibilityWaitInvalid,
        ),
        (
            "write_committed_visibility_pending",
            TransactionAbortReason::WriteCommittedVisibilityPending,
        ),
        ("resync_required", TransactionAbortReason::ResyncRequired),
        (
            "as_of_visibility_timeout",
            TransactionAbortReason::AsOfVisibilityTimeout,
        ),
        ("unknown_table", TransactionAbortReason::UnknownTable),
        ("malformed_marker", TransactionAbortReason::Validation),
        ("validation", TransactionAbortReason::Validation),
        ("fk_cascade_depth", TransactionAbortReason::FkViolation),
        (
            "set_null_requires_nullable",
            TransactionAbortReason::FkViolation,
        ),
        (
            "fk_nested_path_write_unsupported",
            TransactionAbortReason::UnsupportedOperation,
        ),
        (
            "fk_update_unsupported_new_value",
            TransactionAbortReason::UnsupportedOperation,
        ),
        (
            "cursor_with_version_not_supported",
            TransactionAbortReason::UnsupportedOperation,
        ),
        ("table_not_found", TransactionAbortReason::UnknownTable),
        (
            "unknown_repo_scope",
            TransactionAbortReason::UnknownRepoScope,
        ),
        ("batch_table_ref", TransactionAbortReason::InvalidRequest),
        (
            "multi_repo_subscriptions_not_supported",
            TransactionAbortReason::UnsupportedOperation,
        ),
        (
            "subscription_filter_unsupported_operator",
            TransactionAbortReason::UnsupportedOperation,
        ),
        (
            "unique_retry_visibility_wait_timeout",
            TransactionAbortReason::AsOfVisibilityTimeout,
        ),
        ("cursor_expired", TransactionAbortReason::CursorExpired),
        (
            "cursor_limit_exceeded",
            TransactionAbortReason::CursorLimitExceeded,
        ),
        (
            "cursor_page_too_large",
            TransactionAbortReason::CursorPageTooLarge,
        ),
        (
            "cursor_temporal_not_supported",
            TransactionAbortReason::CursorTemporalNotSupported,
        ),
        ("unknown_db", TransactionAbortReason::UnknownDb),
        ("unknown_repo", TransactionAbortReason::UnknownRepo),
        ("cursor_not_found", TransactionAbortReason::CursorNotFound),
        ("not_found", TransactionAbortReason::NotFound),
        ("exists", TransactionAbortReason::AlreadyExists),
        ("already_exists", TransactionAbortReason::AlreadyExists),
        ("still_referenced", TransactionAbortReason::StillReferenced),
        (
            "online_export_not_found",
            TransactionAbortReason::OnlineExportNotFound,
        ),
        (
            "online_export_unavailable",
            TransactionAbortReason::OnlineExportUnavailable,
        ),
        (
            "online_export_already_running",
            TransactionAbortReason::OnlineExportAlreadyRunning,
        ),
        (
            "online_export_scope_unavailable",
            TransactionAbortReason::OnlineExportScopeUnavailable,
        ),
        (
            "backup_already_running",
            TransactionAbortReason::BackupAlreadyRunning,
        ),
        (
            "backup_unavailable",
            TransactionAbortReason::BackupUnavailable,
        ),
        (
            "migration_restart_required",
            TransactionAbortReason::MigrationRestartRequired,
        ),
        (
            "migration_state_changed",
            TransactionAbortReason::MigrationStateChanged,
        ),
        (
            "migration_residual_lag",
            TransactionAbortReason::MigrationResidualLag,
        ),
        (
            "replication_destination_bound",
            TransactionAbortReason::ReplicationDestinationBound,
        ),
        (
            "replication_destination_quarantined",
            TransactionAbortReason::ReplicationDestinationQuarantined,
        ),
        (
            "pending_creation_barrier",
            TransactionAbortReason::PendingCreationBarrier,
        ),
        (
            "index_drain_in_progress",
            TransactionAbortReason::IndexDrainInProgress,
        ),
        (
            "server_shutting_down",
            TransactionAbortReason::ServerShuttingDown,
        ),
        ("result_too_large", TransactionAbortReason::ResultTooLarge),
        (
            "unsupported_field",
            TransactionAbortReason::UnsupportedOperation,
        ),
        (
            "atomic_batch_unsupported",
            TransactionAbortReason::UnsupportedOperation,
        ),
        (
            "online_export_invalid_form",
            TransactionAbortReason::Validation,
        ),
        ("export_scope_denied", TransactionAbortReason::AccessDenied),
        ("reopen_required", TransactionAbortReason::WalRequiresReopen),
        (
            "ephemeral_backend_requires_completed_reseed",
            TransactionAbortReason::ResyncRequired,
        ),
        (
            "seed_competing_owner",
            TransactionAbortReason::ConflictingBinding,
        ),
        (
            "schema_migration_in_progress",
            TransactionAbortReason::SchemaMigrationInProgress,
        ),
        (
            "schema_migration_in_doubt",
            TransactionAbortReason::SchemaMigrationInDoubt,
        ),
        (
            "schema_migration_checksum_mismatch",
            TransactionAbortReason::SchemaMigrationChecksumMismatch,
        ),
        (
            "schema_migration_gap",
            TransactionAbortReason::SchemaMigrationGap,
        ),
        (
            "schema_migration_predecessor_mismatch",
            TransactionAbortReason::SchemaMigrationPredecessorMismatch,
        ),
        (
            "schema_migration_follower_read_only",
            TransactionAbortReason::SchemaMigrationFollowerReadOnly,
        ),
        (
            "schema_migration_durability_unavailable",
            TransactionAbortReason::SchemaMigrationDurabilityUnavailable,
        ),
        (
            "schema_migration_postcondition_failed",
            TransactionAbortReason::SchemaMigrationPostconditionFailed,
        ),
        (
            "schema_migration_identity_mismatch",
            TransactionAbortReason::SchemaMigrationIdentityMismatch,
        ),
        (
            "schema_migration_operation_deferred",
            TransactionAbortReason::SchemaMigrationOperationDeferred,
        ),
        ("server_busy", TransactionAbortReason::ServerBusy),
        ("user_exists", TransactionAbortReason::UserExists),
        ("tx_not_found", TransactionAbortReason::TxNotFound),
        ("tx_too_large", TransactionAbortReason::TxTooLarge),
        (
            "tx_handle_conflict",
            TransactionAbortReason::TxHandleConflict,
        ),
        ("timeout", TransactionAbortReason::Timeout),
        ("lock_timeout", TransactionAbortReason::LockTimeout),
        ("read_only_replica", TransactionAbortReason::ReadOnlyReplica),
        (
            "online_backup_follower_read_only",
            TransactionAbortReason::OnlineBackupFollowerReadOnly,
        ),
        (
            "permission_denied",
            TransactionAbortReason::PermissionDenied,
        ),
        ("hmac_required", TransactionAbortReason::HmacRequired),
        ("hmac_mismatch", TransactionAbortReason::HmacMismatch),
        ("invalid_owner", TransactionAbortReason::InvalidOwner),
        (
            "backup_invalid_destination",
            TransactionAbortReason::BackupInvalidDestination,
        ),
        ("backup_io_error", TransactionAbortReason::BackupIoError),
        ("nesting_too_deep", TransactionAbortReason::NestingTooDeep),
    ];
    for (code, expected) in coded {
        let error = BatchError::query_coded("0", code, "stage refusal");
        assert_eq!(plan_abort_reason(&error), expected, "code {code}");
        assert_eq!(expected.as_u64(), expected.code() as u64, "code {code}");
    }
    assert_eq!(
        plan_abort_reason(&BatchError::WalOutcomeUnknown {
            alias: "0".into(),
            commit_version: 7,
        }),
        TransactionAbortReason::WalOutcomeUnknown
    );
    assert_eq!(
        plan_abort_reason(&BatchError::ExecutionTimedOut { budget_secs: 1 }),
        TransactionAbortReason::Timeout
    );
    assert_eq!(
        plan_abort_reason(&BatchError::LockTimeout {
            aliases: Vec::new()
        }),
        TransactionAbortReason::LockTimeout
    );
    assert_eq!(
        plan_abort_reason(&BatchError::Cancelled),
        TransactionAbortReason::Cancelled
    );
    assert_eq!(
        plan_abort_reason(&BatchError::CrossRepoNotSupported {
            repos: vec!["a".into(), "b".into()],
        }),
        TransactionAbortReason::UnsupportedOperation
    );
    assert_eq!(
        plan_abort_reason(&BatchError::CursorExpired {
            cursor_id: shamir_query_types::wire::CursorId(1),
        }),
        TransactionAbortReason::CursorExpired
    );
    assert_eq!(
        plan_abort_reason(&BatchError::CursorLimitExceeded { limit: 8 }),
        TransactionAbortReason::CursorLimitExceeded
    );
    assert_eq!(
        plan_abort_reason(&BatchError::CursorPageTooLarge { size: 64, max: 32 }),
        TransactionAbortReason::CursorPageTooLarge
    );
    assert_eq!(
        plan_abort_reason(&BatchError::CursorTemporalNotSupported),
        TransactionAbortReason::CursorTemporalNotSupported
    );
    assert_eq!(
        plan_abort_reason(&BatchError::CursorWithVersionNotSupported),
        TransactionAbortReason::UnsupportedOperation
    );
    assert_eq!(
        plan_abort_reason(&BatchError::CursorNotFound {
            cursor_id: shamir_query_types::wire::CursorId(3),
        }),
        TransactionAbortReason::CursorNotFound
    );
    assert_eq!(
        plan_abort_reason(&BatchError::LimitExceeded {
            kind: LimitKind::ResultBytes,
            actual: 1024,
            max: 512,
        }),
        TransactionAbortReason::ResultTooLarge
    );
    assert_eq!(
        plan_abort_reason(&BatchError::LimitExceeded {
            kind: LimitKind::Work,
            actual: 1024,
            max: 512,
        }),
        TransactionAbortReason::Validation
    );
    for error in [
        BatchError::NestingTooDeep { depth: 5, max: 4 },
        BatchError::LimitExceeded {
            kind: LimitKind::Depth,
            actual: 5,
            max: 4,
        },
    ] {
        assert_eq!(
            plan_abort_reason(&error),
            TransactionAbortReason::NestingTooDeep
        );
    }
    assert_eq!(
        plan_abort_reason(&BatchError::query_coded("0", "private_failure", "x")),
        TransactionAbortReason::Internal
    );
}

#[test]
fn wal_disk_failure_commit_aborts_with_wal_durability_reason() {
    let error = crate::tx::CommitError::Storage(shamir_storage::error::DbError::Storage(
        "wal frame not written".into(),
    ));
    let info = commit_error_transaction_info(error, 21, 100);
    assert_eq!(info.status, TransactionStatus::Aborted);
    assert_eq!(
        info.abort_reason(),
        Some(TransactionAbortReason::WalDurability)
    );
    assert_eq!(info.abort_code, Some(14));
    assert_eq!(
        info.reason,
        Some(WireFault::code(WireFaultCode::WalDurability))
    );
    assert_eq!(info.validate(), Ok(()));
    let decoded: TransactionInfo = wire_decode(&wire_encode(&info).unwrap()).unwrap();
    assert_eq!(decoded, info);
    assert_eq!(
        decoded.abort_reason(),
        Some(TransactionAbortReason::WalDurability)
    );
}

#[test]
fn validator_rejection_commit_aborts_with_validation_reason() {
    let error = crate::tx::CommitError::Storage(shamir_storage::error::DbError::ValidatorRejected(
        Vec::new(),
    ));
    let info = commit_error_transaction_info(error, 22, 100);
    assert_eq!(info.status, TransactionStatus::Aborted);
    assert_eq!(
        info.abort_reason(),
        Some(TransactionAbortReason::Validation)
    );
    assert_eq!(info.abort_code, Some(6));
    assert_eq!(
        info.reason,
        Some(WireFault::code(WireFaultCode::Validation))
    );
}

#[test]
fn commit_conflict_abort_survives_numeric_wire_with_tx_conflict_reason() {
    let error = crate::tx::CommitError::SsiConflict { key: "k".into() };
    let info = commit_error_transaction_info(error, 23, 100);
    assert_eq!(info.status, TransactionStatus::Aborted);
    assert_eq!(
        info.abort_reason(),
        Some(TransactionAbortReason::TxConflict)
    );
    assert_eq!(info.abort_code, Some(15));
    let decoded: TransactionInfo = wire_decode(&wire_encode(&info).unwrap()).unwrap();
    assert_eq!(
        decoded.abort_reason(),
        Some(TransactionAbortReason::TxConflict)
    );
    assert_eq!(decoded.abort_code, Some(15));
}

#[test]
fn for_each_committed_prefix_abort_names_the_prefix_and_numeric_reason() {
    let info = TransactionInfo::aborted_reason(24, TransactionAbortReason::TxConflict);
    let err = transactional_body_outcome_error("loop", &info, Some(2))
        .expect("aborted outcome must produce an error");
    assert_eq!(err.code(), Some("transaction_aborted"));
    match err {
        BatchError::QueryError { message, .. } => {
            assert!(message.contains("fault tx_conflict (15)"), "{message}");
            assert!(message.contains("abort code tx_conflict"), "{message}");
            assert!(
                message.contains("2 earlier iteration(s) committed and are not rolled back"),
                "{message}"
            );
        }
        other => panic!("expected coded query error, got {other:?}"),
    }
    let no_prefix = transactional_body_outcome_error("loop", &info, Some(0))
        .expect("aborted outcome must produce an error");
    assert_eq!(no_prefix.code(), Some("tx_conflict"));
    let unknown_prefix = transactional_body_outcome_error("loop", &info, None)
        .expect("aborted outcome must produce an error");
    assert_eq!(unknown_prefix.code(), Some("transaction_aborted"));
}

#[test]
fn commit_storage_aborts_use_m1_dedicated_codes() {
    let cases = [
        (
            shamir_storage::error::DbError::NotFound("missing".into()),
            TransactionAbortReason::NotFound,
            WireFaultCode::NotFound,
        ),
        (
            shamir_storage::error::DbError::IndexDrainInProgress("idx".into()),
            TransactionAbortReason::IndexDrainInProgress,
            WireFaultCode::IndexDrainInProgress,
        ),
        (
            shamir_storage::error::DbError::ReplicationDestinationBound {
                detail: "bound".into(),
            },
            TransactionAbortReason::ReplicationDestinationBound,
            WireFaultCode::ReplicationDestinationBound,
        ),
        (
            shamir_storage::error::DbError::ReplicationDestinationQuarantined {
                detail: "quarantined".into(),
            },
            TransactionAbortReason::ReplicationDestinationQuarantined,
            WireFaultCode::ReplicationDestinationQuarantined,
        ),
        (
            shamir_storage::error::DbError::subscription_catalogue("sub", "invalid row"),
            TransactionAbortReason::Internal,
            WireFaultCode::Internal,
        ),
        (
            shamir_storage::error::DbError::AtomicBatchUnsupported("backend".into()),
            TransactionAbortReason::UnsupportedOperation,
            WireFaultCode::UnsupportedOperation,
        ),
    ];
    for (error, reason, code) in cases {
        let info = commit_error_transaction_info(crate::tx::CommitError::Storage(error), 21, 100);
        assert_eq!(info.status, TransactionStatus::Aborted, "{code:?}");
        assert_eq!(info.abort_reason(), Some(reason), "{code:?}");
        assert_eq!(info.reason, Some(WireFault::code(code)), "{code:?}");
    }
}
