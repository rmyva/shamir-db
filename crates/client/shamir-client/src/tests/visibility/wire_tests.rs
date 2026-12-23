use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::oneshot;

use crate::client::{await_pending_response, Lifecycle};
use crate::{
    ClientError, DbRequest, DbResponse, VisibilityState, VisibilityWait, CURRENT_QUERY_LANG_VERSION,
};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{WireFault, WireFaultCode};

#[test]
fn bounded_zero_and_u64_positions_roundtrip() {
    for version in [9_007_199_254_740_993, u64::MAX] {
        let request = DbRequest::WaitForVisibility {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: "db".into(),
            repo: "main".into(),
            version,
            visibility_wait: VisibilityWait::Bounded { timeout_ms: 0 },
        };
        let bytes = wire_encode(&request).unwrap();
        let decoded: DbRequest = wire_decode(&bytes).unwrap();
        assert!(
            matches!(decoded, DbRequest::WaitForVisibility {
                version: actual,
                visibility_wait: VisibilityWait::Bounded { timeout_ms: 0 },
                query_version: CURRENT_QUERY_LANG_VERSION,
                ..
            } if actual == version),
            "{decoded:?}",
        );
        let response = DbResponse::VisibilityObserved {
            version,
            visibility: VisibilityState::Visible,
        };
        let bytes = wire_encode(&response).unwrap();
        let decoded: DbResponse = wire_decode(&bytes).unwrap();
        assert!(
            matches!(decoded, DbResponse::VisibilityObserved {
                version: actual,
                visibility: VisibilityState::Visible,
            } if actual == version),
            "{decoded:?}",
        );
    }
}

#[tokio::test(start_paused = true)]
async fn commit_transport_timeout_has_one_request_and_no_replay() {
    // Setup-only log lock; never held across await.
    let log = Arc::new(Mutex::new(Vec::new()));
    let request = DbRequest::TxCommit {
        query_version: CURRENT_QUERY_LANG_VERSION,
        visibility_wait: Some(VisibilityWait::Bounded { timeout_ms: 0 }),
        db: "db".into(),
        tx_handle: u64::MAX,
    };
    let send = async {
        log.lock().unwrap().push(wire_encode(&request).unwrap());
        let state = Lifecycle::new();
        let (tx, rx) = oneshot::channel();
        let _ = state.pending.map.insert_sync(1, tx);
        let response =
            await_pending_response(rx, Some(Duration::from_millis(50)), &state, 1).await?;
        wire_decode(&response).map_err(|e| ClientError::Protocol(e.to_string()))
    };
    let result = crate::visibility::commit_once(&request, send).await;
    assert!(
        matches!(result, Err(ClientError::RequestTimeout(_, _))),
        "{result:?}",
    );
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 1);
    let decoded: DbRequest = wire_decode(&log[0]).unwrap();
    assert!(
        matches!(
            decoded,
            DbRequest::TxCommit {
                tx_handle: u64::MAX,
                query_version: CURRENT_QUERY_LANG_VERSION,
                ..
            }
        ),
        "{decoded:?}",
    );
}

#[tokio::test]
async fn reconciliation_validates_target_and_prefix() {
    let observed = crate::visibility::observe_once(u64::MAX, async {
        Ok(DbResponse::VisibilityObserved {
            version: u64::MAX,
            visibility: VisibilityState::Visible,
        })
    })
    .await
    .unwrap();
    assert_eq!(observed, VisibilityState::Visible);
    let mismatch = crate::visibility::observe_once(1, async {
        Ok(DbResponse::VisibilityObserved {
            version: 2,
            visibility: VisibilityState::Visible,
        })
    })
    .await;
    assert!(
        matches!(mismatch, Err(ClientError::Protocol(_))),
        "{mismatch:?}",
    );
}

#[test]
fn unsupported_protocol_error_remains_classified() {
    let result = crate::visibility::map_response(DbResponse::Error {
        fault: Box::new(WireFault::code(WireFaultCode::UnsupportedOperation)),
    });
    assert!(
        matches!(&result, Err(ClientError::Db { code, .. }) if code == "unsupported_operation"),
        "{result:?}",
    );
}

/// The rendered fault message is NEVER empty: a bare numeric fault (the
/// shape every opaque CI failure used to print) still names the code in
/// words plus the stable label.
#[test]
fn render_fault_names_bare_code_and_is_never_empty() {
    let (code, message) = crate::error::render_fault(&WireFault::code(WireFaultCode::Internal));
    assert_eq!(code, "internal");
    assert!(
        message.contains("internal") && message.contains("internal server error"),
        "bare fault must name its code in words: {message:?}",
    );
    let (_, message) = crate::error::render_fault(&WireFault::code(WireFaultCode::AccessDenied));
    assert!(!message.is_empty(), "every code renders words");
}

/// Every present structured member appears in the rendered message; the
/// stable code label is always included.
#[test]
fn render_fault_lists_every_present_member() {
    let mut fault = WireFault::code(WireFaultCode::Validation);
    fault.repo = Some(7);
    fault.row_index = Some(3);
    fault.grammar_member = Some(13);
    fault.numeric_limit = Some(4096);
    let (code, message) = crate::error::render_fault(&fault);
    assert_eq!(code, "validation");
    for fragment in ["repo=7", "row=3", "member=13", "limit=4096", "validation"] {
        assert!(
            message.contains(fragment),
            "rendered message must carry {fragment:?}: {message:?}",
        );
    }
}

/// A nesting refusal states its bound, and a binding can read it back.
#[test]
fn a_nesting_refusal_renders_its_limit() {
    let fault = WireFault {
        numeric_limit: Some(64),
        ..WireFault::code(WireFaultCode::NestingTooDeep)
    };
    let (code, message) = crate::error::render_fault(&fault);
    assert_eq!(code, "nesting_too_deep");
    assert!(message.ends_with(" limit=64"), "{message:?}");
    assert_eq!(crate::rendered_limit(&message), Some(64));
    let (_, bare) = crate::error::render_fault(&WireFault::code(WireFaultCode::NestingTooDeep));
    assert_eq!(crate::rendered_limit(&bare), None);
}

/// Table pinning number <-> label <-> rendered public variant for ALL
/// codes, including the new visibility family (FK1 §15: stable one-to-one
/// mapping; never renumber).
#[test]
fn fault_code_table_pins_numbers_labels_and_rendering() {
    const TABLE: &[(u64, &str, WireFaultCode)] = &[
        (0, "invalid_request", WireFaultCode::InvalidRequest),
        (1, "unknown_field_id", WireFaultCode::UnknownFieldId),
        (2, "dictionary_mismatch", WireFaultCode::DictionaryMismatch),
        (3, "access_denied", WireFaultCode::AccessDenied),
        (
            4,
            "interner_quota_exceeded",
            WireFaultCode::InternerQuotaExceeded,
        ),
        (5, "bad_slot", WireFaultCode::BadSlot),
        (6, "validation", WireFaultCode::Validation),
        (7, "unique_violation", WireFaultCode::UniqueViolation),
        (8, "fk_violation", WireFaultCode::FkViolation),
        (
            9,
            "unsupported_operation",
            WireFaultCode::UnsupportedOperation,
        ),
        (10, "internal", WireFaultCode::Internal),
        (11, "conflicting_binding", WireFaultCode::ConflictingBinding),
        (12, "missing_binding", WireFaultCode::MissingBinding),
        (13, "ambiguous_output", WireFaultCode::AmbiguousOutput),
        (14, "wal_durability", WireFaultCode::WalDurability),
        (15, "tx_conflict", WireFaultCode::TxConflict),
        (16, "version_conflict", WireFaultCode::VersionConflict),
        (17, "wal_requires_reopen", WireFaultCode::WalRequiresReopen),
        (18, "wal_outcome_unknown", WireFaultCode::WalOutcomeUnknown),
        (
            19,
            "wal_retention_exceeded",
            WireFaultCode::WalRetentionExceeded,
        ),
        (
            20,
            "commit_admission_refused",
            WireFaultCode::CommitAdmissionRefused,
        ),
        (21, "cancelled", WireFaultCode::Cancelled),
        (22, "table_migrating", WireFaultCode::MigrationFrozen),
        (
            23,
            "call_in_tx_not_supported",
            WireFaultCode::CallInTxNotSupported,
        ),
        (24, "unbound_param", WireFaultCode::UnboundParam),
        (25, "tx_expired", WireFaultCode::TxExpired),
        (26, "skip_aborted", WireFaultCode::SkipAborted),
        (27, "as_of_future_version", WireFaultCode::AsOfFutureVersion),
        (
            28,
            "as_of_reopen_required",
            WireFaultCode::AsOfReopenRequired,
        ),
        (
            29,
            "visibility_future_version",
            WireFaultCode::VisibilityFutureVersion,
        ),
        (
            30,
            "visibility_wait_invalid",
            WireFaultCode::VisibilityWaitInvalid,
        ),
        (
            31,
            "write_committed_visibility_pending",
            WireFaultCode::WriteCommittedVisibilityPending,
        ),
        (32, "resync_required", WireFaultCode::ResyncRequired),
        (
            33,
            "as_of_visibility_timeout",
            WireFaultCode::AsOfVisibilityTimeout,
        ),
        (34, "cursor_expired", WireFaultCode::CursorExpired),
        (
            35,
            "cursor_limit_exceeded",
            WireFaultCode::CursorLimitExceeded,
        ),
        (
            36,
            "cursor_page_too_large",
            WireFaultCode::CursorPageTooLarge,
        ),
        (
            37,
            "cursor_temporal_not_supported",
            WireFaultCode::CursorTemporalNotSupported,
        ),
        (38, "unknown_db", WireFaultCode::UnknownDb),
        (39, "unknown_repo", WireFaultCode::UnknownRepo),
        (40, "unknown_table", WireFaultCode::UnknownTable),
        (41, "cursor_not_found", WireFaultCode::CursorNotFound),
        (42, "not_found", WireFaultCode::NotFound),
        (43, "exists", WireFaultCode::AlreadyExists),
        (44, "still_referenced", WireFaultCode::StillReferenced),
        (
            45,
            "online_export_not_found",
            WireFaultCode::OnlineExportNotFound,
        ),
        (
            46,
            "online_export_unavailable",
            WireFaultCode::OnlineExportUnavailable,
        ),
        (
            47,
            "online_export_already_running",
            WireFaultCode::OnlineExportAlreadyRunning,
        ),
        (
            48,
            "online_export_scope_unavailable",
            WireFaultCode::OnlineExportScopeUnavailable,
        ),
        (
            49,
            "backup_already_running",
            WireFaultCode::BackupAlreadyRunning,
        ),
        (50, "backup_unavailable", WireFaultCode::BackupUnavailable),
        (
            51,
            "migration_restart_required",
            WireFaultCode::MigrationRestartRequired,
        ),
        (
            52,
            "migration_state_changed",
            WireFaultCode::MigrationStateChanged,
        ),
        (
            53,
            "migration_residual_lag",
            WireFaultCode::MigrationResidualLag,
        ),
        (
            54,
            "replication_destination_bound",
            WireFaultCode::ReplicationDestinationBound,
        ),
        (
            55,
            "replication_destination_quarantined",
            WireFaultCode::ReplicationDestinationQuarantined,
        ),
        (
            56,
            "pending_creation_barrier",
            WireFaultCode::PendingCreationBarrier,
        ),
        (
            57,
            "index_drain_in_progress",
            WireFaultCode::IndexDrainInProgress,
        ),
        (
            58,
            "server_shutting_down",
            WireFaultCode::ServerShuttingDown,
        ),
        (59, "result_too_large", WireFaultCode::ResultTooLarge),
        (
            60,
            "schema_migration_in_progress",
            WireFaultCode::SchemaMigrationInProgress,
        ),
        (
            61,
            "schema_migration_in_doubt",
            WireFaultCode::SchemaMigrationInDoubt,
        ),
        (
            62,
            "schema_migration_checksum_mismatch",
            WireFaultCode::SchemaMigrationChecksumMismatch,
        ),
        (
            63,
            "schema_migration_gap",
            WireFaultCode::SchemaMigrationGap,
        ),
        (
            64,
            "schema_migration_predecessor_mismatch",
            WireFaultCode::SchemaMigrationPredecessorMismatch,
        ),
        (
            65,
            "schema_migration_follower_read_only",
            WireFaultCode::SchemaMigrationFollowerReadOnly,
        ),
        (
            66,
            "schema_migration_durability_unavailable",
            WireFaultCode::SchemaMigrationDurabilityUnavailable,
        ),
        (
            67,
            "schema_migration_postcondition_failed",
            WireFaultCode::SchemaMigrationPostconditionFailed,
        ),
        (
            68,
            "schema_migration_identity_mismatch",
            WireFaultCode::SchemaMigrationIdentityMismatch,
        ),
        (
            69,
            "schema_migration_operation_deferred",
            WireFaultCode::SchemaMigrationOperationDeferred,
        ),
        (70, "server_busy", WireFaultCode::ServerBusy),
        (71, "user_exists", WireFaultCode::UserExists),
        (72, "tx_not_found", WireFaultCode::TxNotFound),
        (73, "tx_too_large", WireFaultCode::TxTooLarge),
        (74, "tx_handle_conflict", WireFaultCode::TxHandleConflict),
        (75, "timeout", WireFaultCode::Timeout),
        (76, "lock_timeout", WireFaultCode::LockTimeout),
        (77, "read_only_replica", WireFaultCode::ReadOnlyReplica),
        (
            78,
            "online_backup_follower_read_only",
            WireFaultCode::OnlineBackupFollowerReadOnly,
        ),
        (79, "permission_denied", WireFaultCode::PermissionDenied),
        (80, "hmac_required", WireFaultCode::HmacRequired),
        (81, "hmac_mismatch", WireFaultCode::HmacMismatch),
        (82, "invalid_owner", WireFaultCode::InvalidOwner),
        (
            83,
            "backup_invalid_destination",
            WireFaultCode::BackupInvalidDestination,
        ),
        (84, "backup_io_error", WireFaultCode::BackupIoError),
        (85, "nesting_too_deep", WireFaultCode::NestingTooDeep),
    ];
    for &(n, label, variant) in TABLE {
        assert_eq!(variant as u64, n, "code {label}");
        let fault = WireFault::code(variant);
        let (code, message) = crate::error::render_fault(&fault);
        assert_eq!(code, label);
        assert!(message.contains(label), "{message:?} must name {label}");
        assert!(!message.is_empty());
    }
}
