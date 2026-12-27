//! Legacy string-code → `WireFault` bridge for the field-ID wire (FK1 §15).
//!
//! `DbResponse::Error` now carries the flat `WireFault` map
//! (`{0:code, …}`); member 1 (free-text DB message) is forbidden on the
//! wire. Server code and tests still speak the historical string
//! classifications, so this module owns the ONE mapping between the
//! legacy labels and the numeric fault-code namespace, plus local
//! (non-wire) accessors that reconstruct the legacy pair for tests.

use shamir_query_types::wire::{nesting_limit_in, DbResponse, WireFault, WireFaultCode};

/// Map a stable error classification onto the numeric fault-code namespace.
/// A label with no decision (a function's or a validator's own) maps to the
/// safe generic `InvalidRequest`.
pub fn fault_code(code: &str) -> WireFaultCode {
    decided_fault_code(code).unwrap_or(WireFaultCode::InvalidRequest)
}

/// The decided code of a refusal label; `None` for a label nobody classified.
/// Every label the server writes itself has an arm here (a source scan test
/// holds that).
pub(crate) fn decided_fault_code(code: &str) -> Option<WireFaultCode> {
    Some(match code {
        "invalid_request" => WireFaultCode::InvalidRequest,
        "unknown_field_id" => WireFaultCode::UnknownFieldId,
        "dictionary_mismatch" => WireFaultCode::DictionaryMismatch,
        "access_denied"
        | "auth_failed"
        | "denied_repo"
        | "tx_forbidden"
        | "export_scope_denied" => WireFaultCode::AccessDenied,
        "interner_quota_exceeded" => WireFaultCode::InternerQuotaExceeded,
        "bad_slot" => WireFaultCode::BadSlot,
        // Caller-shape / limit refusals share `Validation` (the namespace
        // has no per-limit codes). Cursor expiry / pagination refusals have
        // dedicated codes 34-36 so the mapping stays one-to-one for tests.
        "validation"
        | "bad_schema"
        | "malformed_marker"
        | "pagination_too_large"
        | "work_budget_exceeded"
        | "too_many_iterations"
        | "limits"
        | "invalid_page_size"
        | "online_export_invalid_scope"
        | "online_export_invalid_form"
        | "binding_destination_mismatch"
        | "seed_ordinary_repository"
        | "seed_wrong_scope"
        | "seed_wrong_publication"
        | "seed_missing_identity"
        | "seed_wrong_identity"
        | "seed_wrong_history_epoch"
        | "seed_wrong_schema"
        | "seed_horizon_above_bookmark"
        | "seed_bookmark_overflow" => WireFaultCode::Validation,
        "cursor_expired" => WireFaultCode::CursorExpired,
        "cursor_limit_exceeded" => WireFaultCode::CursorLimitExceeded,
        "cursor_page_too_large" => WireFaultCode::CursorPageTooLarge,
        "unique_violation" => WireFaultCode::UniqueViolation,
        "fk_violation"
        | "fk_restrict"
        | "fk_actions"
        | "fk_on_update"
        | "fk_cascade_depth"
        | "set_null_requires_nullable" => WireFaultCode::FkViolation,
        "unsupported_operation"
        | "not_supported"
        | "online_export_not_configured"
        | "atomic_batch_unsupported"
        | "multi_repo_subscriptions_not_supported"
        | "subscription_filter_unsupported_operator"
        | "fk_nested_path_write_unsupported"
        | "fk_update_unsupported_new_value"
        | "tx_cross_repo_not_supported"
        | "cursor_with_version_not_supported"
        | "unsupported_field"
        | "experimental_feature_disabled"
        | "online_export_unsupported"
        | "nested_path_transform_not_supported"
        | "self_referential_cascade_not_supported" => WireFaultCode::UnsupportedOperation,
        "cursor_temporal_not_supported" => WireFaultCode::CursorTemporalNotSupported,
        "internal"
        | "internal_error"
        | "encode_error"
        | "persist_failed"
        | "cascade_drop_failed"
        | "seed_upstream_unavailable"
        | "seed_storage_failure"
        | "migration_start_error"
        | "migration_cutover_error"
        | "subscription_catalogue_invalid"
        | "cursor_error"
        | "tx_error"
        | "interner_id_not_issued" => WireFaultCode::Internal,
        "conflicting_binding" => WireFaultCode::ConflictingBinding,
        "missing_binding" => WireFaultCode::MissingBinding,
        "ambiguous_output" => WireFaultCode::AmbiguousOutput,
        "wal_durability" => WireFaultCode::WalDurability,
        "tx_conflict" => WireFaultCode::TxConflict,
        "version_conflict" => WireFaultCode::VersionConflict,
        "wal_requires_reopen" | "repo_requires_reopen" | "reopen_required" => {
            WireFaultCode::WalRequiresReopen
        }
        "wal_outcome_unknown" => WireFaultCode::WalOutcomeUnknown,
        "wal_retention_exceeded" => WireFaultCode::WalRetentionExceeded,
        "commit_admission_refused" => WireFaultCode::CommitAdmissionRefused,
        "cancelled" => WireFaultCode::Cancelled,
        // The table freeze only; schema migrations have their own codes.
        "table_migrating" => WireFaultCode::MigrationFrozen,
        "schema_migration_in_progress" => WireFaultCode::SchemaMigrationInProgress,
        "schema_migration_in_doubt" => WireFaultCode::SchemaMigrationInDoubt,
        "schema_migration_checksum_mismatch" => WireFaultCode::SchemaMigrationChecksumMismatch,
        "schema_migration_gap" => WireFaultCode::SchemaMigrationGap,
        "schema_migration_predecessor_mismatch" => {
            WireFaultCode::SchemaMigrationPredecessorMismatch
        }
        "schema_migration_follower_read_only" => WireFaultCode::SchemaMigrationFollowerReadOnly,
        "schema_migration_durability_unavailable" => {
            WireFaultCode::SchemaMigrationDurabilityUnavailable
        }
        "schema_migration_postcondition_failed" => {
            WireFaultCode::SchemaMigrationPostconditionFailed
        }
        "schema_migration_identity_mismatch" => WireFaultCode::SchemaMigrationIdentityMismatch,
        "schema_migration_operation_deferred" => WireFaultCode::SchemaMigrationOperationDeferred,
        "server_busy" => WireFaultCode::ServerBusy,
        "user_exists" => WireFaultCode::UserExists,
        "tx_not_found" => WireFaultCode::TxNotFound,
        "tx_too_large" => WireFaultCode::TxTooLarge,
        "tx_handle_conflict" => WireFaultCode::TxHandleConflict,
        "timeout" => WireFaultCode::Timeout,
        "lock_timeout" => WireFaultCode::LockTimeout,
        "read_only_replica" => WireFaultCode::ReadOnlyReplica,
        "online_backup_follower_read_only" => WireFaultCode::OnlineBackupFollowerReadOnly,
        "permission_denied" => WireFaultCode::PermissionDenied,
        "hmac_required" => WireFaultCode::HmacRequired,
        "hmac_mismatch" => WireFaultCode::HmacMismatch,
        "invalid_owner" => WireFaultCode::InvalidOwner,
        "backup_invalid_destination" => WireFaultCode::BackupInvalidDestination,
        "backup_io_error" => WireFaultCode::BackupIoError,
        "nesting_too_deep" => WireFaultCode::NestingTooDeep,
        "call_in_tx_not_supported" | "nested_tx_not_supported" => {
            WireFaultCode::CallInTxNotSupported
        }
        "unbound_param" => WireFaultCode::UnboundParam,
        "tx_expired" => WireFaultCode::TxExpired,
        "skip_aborted" => WireFaultCode::SkipAborted,
        "unique_retry_visibility_wait_timeout" => WireFaultCode::AsOfVisibilityTimeout,
        "as_of_future_version" => WireFaultCode::AsOfFutureVersion,
        "as_of_below_history_floor" => WireFaultCode::AsOfBelowHistoryFloor,
        "as_of_reopen_required" => WireFaultCode::AsOfReopenRequired,
        "visibility_future_version" => WireFaultCode::VisibilityFutureVersion,
        "visibility_wait_invalid" => WireFaultCode::VisibilityWaitInvalid,
        "write_committed_visibility_pending" => WireFaultCode::WriteCommittedVisibilityPending,
        "resync_required"
        | "ephemeral_backend_requires_completed_reseed"
        | "seed_incomplete_install"
        | "seed_source_regression" => WireFaultCode::ResyncRequired,
        "as_of_visibility_timeout" => WireFaultCode::AsOfVisibilityTimeout,
        "seed_competing_owner" | "seed_conflicting_binding" => WireFaultCode::ConflictingBinding,
        // M1.2: newly separated legacy labels with dedicated codes 38-59.
        "unknown_db" => WireFaultCode::UnknownDb,
        "unknown_repo" => WireFaultCode::UnknownRepo,
        "unknown_table" | "table_not_found" => WireFaultCode::UnknownTable,
        "cursor_not_found" => WireFaultCode::CursorNotFound,
        "not_found" | "index_not_found" => WireFaultCode::NotFound,
        "exists" | "already_exists" => WireFaultCode::AlreadyExists,
        "still_referenced" | "drop_refused_bound" => WireFaultCode::StillReferenced,
        // Schema rule refusals and the DDL refusals an index resolves.
        "missing_required" => WireFaultCode::MissingRequired,
        "type_mismatch" => WireFaultCode::TypeMismatch,
        "out_of_range" => WireFaultCode::OutOfRange,
        "not_in_enum" => WireFaultCode::NotInEnum,
        "wrong_length" => WireFaultCode::WrongLength,
        "too_short" => WireFaultCode::TooShort,
        "too_long" => WireFaultCode::TooLong,
        "null_not_allowed" => WireFaultCode::NullNotAllowed,
        "bad_format" => WireFaultCode::BadFormat,
        "compare_violation" => WireFaultCode::CompareViolation,
        "fk_requires_index" => WireFaultCode::FkRequiresIndex,
        "unique_requires_index" => WireFaultCode::UniqueRequiresIndex,
        "online_export_not_found" => WireFaultCode::OnlineExportNotFound,
        "online_export_unavailable" => WireFaultCode::OnlineExportUnavailable,
        "online_export_already_running" => WireFaultCode::OnlineExportAlreadyRunning,
        "online_export_scope_unavailable" => WireFaultCode::OnlineExportScopeUnavailable,
        "backup_already_running" => WireFaultCode::BackupAlreadyRunning,
        "backup_unavailable" => WireFaultCode::BackupUnavailable,
        "migration_restart_required" => WireFaultCode::MigrationRestartRequired,
        "migration_state_changed" => WireFaultCode::MigrationStateChanged,
        "migration_residual_lag" => WireFaultCode::MigrationResidualLag,
        "replication_destination_bound" => WireFaultCode::ReplicationDestinationBound,
        "replication_destination_quarantined" => WireFaultCode::ReplicationDestinationQuarantined,
        "pending_creation_barrier" => WireFaultCode::PendingCreationBarrier,
        "index_drain_in_progress" => WireFaultCode::IndexDrainInProgress,
        "server_shutting_down" => WireFaultCode::ServerShuttingDown,
        "result_too_large" => WireFaultCode::ResultTooLarge,
        "rename_index_failed" => WireFaultCode::RenameIndexFailed,
        "cross_family_collision" => WireFaultCode::CrossFamilyCollision,
        "repository_replaced" => WireFaultCode::RepositoryReplaced,
        "gateway_op_disallowed" => WireFaultCode::GatewayOpDisallowed,
        "invalid_username" => WireFaultCode::InvalidUsername,
        "tx_already_open" => WireFaultCode::TxAlreadyOpen,
        "tx_wrong_db" => WireFaultCode::TxWrongDb,
        "tx_wrong_repo" => WireFaultCode::TxWrongRepo,
        "unknown_repo_scope" => WireFaultCode::UnknownRepoScope,
        "buffer_config_no_effect" => WireFaultCode::BufferConfigNoEffect,
        "cursor_id_conflict" => WireFaultCode::CursorIdConflict,
        "unsupported_query_version" => WireFaultCode::UnsupportedQueryVersion,
        "transaction_aborted" => WireFaultCode::TransactionAborted,
        "tx_rollback_only" => WireFaultCode::TxRollbackOnly,
        // Untagged refusals and a table reference no batch scope can resolve.
        "query" | "batch_table_ref" => WireFaultCode::InvalidRequest,
        _ => return None,
    })
}

/// Inverse of [`fault_code`] for local test assertions only. Codes that
/// folded onto the same fault resolve to that fault's primary legacy
/// label. Never serialized to the wire.
pub fn db_fault_label(fault: &WireFault) -> String {
    match fault.code {
        WireFaultCode::AccessDenied => "access_denied".to_string(),
        WireFaultCode::DictionaryMismatch => "dictionary_mismatch".to_string(),
        WireFaultCode::UnknownFieldId => "unknown_field_id".to_string(),
        WireFaultCode::InternerQuotaExceeded => "interner_quota_exceeded".to_string(),
        WireFaultCode::BadSlot => "bad_slot".to_string(),
        WireFaultCode::Validation => "validation".to_string(),
        WireFaultCode::UniqueViolation => "unique_violation".to_string(),
        WireFaultCode::FkViolation => "fk_violation".to_string(),
        WireFaultCode::UnsupportedOperation => "not_supported".to_string(),
        WireFaultCode::Internal => "internal_error".to_string(),
        WireFaultCode::ConflictingBinding => "conflicting_binding".to_string(),
        WireFaultCode::MissingBinding => "missing_binding".to_string(),
        WireFaultCode::AmbiguousOutput => "ambiguous_output".to_string(),
        WireFaultCode::InvalidRequest => "invalid_request".to_string(),
        WireFaultCode::WalDurability => "wal_durability".to_string(),
        WireFaultCode::TxConflict => "tx_conflict".to_string(),
        WireFaultCode::VersionConflict => "version_conflict".to_string(),
        WireFaultCode::WalRequiresReopen => "wal_requires_reopen".to_string(),
        WireFaultCode::WalOutcomeUnknown => "wal_outcome_unknown".to_string(),
        WireFaultCode::WalRetentionExceeded => "wal_retention_exceeded".to_string(),
        WireFaultCode::CommitAdmissionRefused => "commit_admission_refused".to_string(),
        WireFaultCode::Cancelled => "cancelled".to_string(),
        WireFaultCode::MigrationFrozen => "table_migrating".to_string(),
        WireFaultCode::CallInTxNotSupported => "call_in_tx_not_supported".to_string(),
        WireFaultCode::UnboundParam => "unbound_param".to_string(),
        WireFaultCode::TxExpired => "tx_expired".to_string(),
        WireFaultCode::SkipAborted => "skip_aborted".to_string(),
        WireFaultCode::AsOfFutureVersion => "as_of_future_version".to_string(),
        WireFaultCode::AsOfBelowHistoryFloor => "as_of_below_history_floor".to_string(),
        WireFaultCode::AsOfReopenRequired => "as_of_reopen_required".to_string(),
        WireFaultCode::VisibilityFutureVersion => "visibility_future_version".to_string(),
        WireFaultCode::VisibilityWaitInvalid => "visibility_wait_invalid".to_string(),
        WireFaultCode::WriteCommittedVisibilityPending => {
            "write_committed_visibility_pending".to_string()
        }
        WireFaultCode::ResyncRequired => "resync_required".to_string(),
        WireFaultCode::AsOfVisibilityTimeout => "as_of_visibility_timeout".to_string(),
        WireFaultCode::CursorExpired => "cursor_expired".to_string(),
        WireFaultCode::CursorLimitExceeded => "cursor_limit_exceeded".to_string(),
        WireFaultCode::CursorPageTooLarge => "cursor_page_too_large".to_string(),
        WireFaultCode::CursorTemporalNotSupported => "cursor_temporal_not_supported".to_string(),
        WireFaultCode::UnknownDb => "unknown_db".to_string(),
        WireFaultCode::UnknownRepo => "unknown_repo".to_string(),
        WireFaultCode::UnknownTable => "unknown_table".to_string(),
        WireFaultCode::CursorNotFound => "cursor_not_found".to_string(),
        WireFaultCode::NotFound => "not_found".to_string(),
        WireFaultCode::AlreadyExists => "exists".to_string(),
        WireFaultCode::StillReferenced => "still_referenced".to_string(),
        WireFaultCode::OnlineExportNotFound => "online_export_not_found".to_string(),
        WireFaultCode::OnlineExportUnavailable => "online_export_unavailable".to_string(),
        WireFaultCode::OnlineExportAlreadyRunning => "online_export_already_running".to_string(),
        WireFaultCode::OnlineExportScopeUnavailable => {
            "online_export_scope_unavailable".to_string()
        }
        WireFaultCode::BackupAlreadyRunning => "backup_already_running".to_string(),
        WireFaultCode::BackupUnavailable => "backup_unavailable".to_string(),
        WireFaultCode::MigrationRestartRequired => "migration_restart_required".to_string(),
        WireFaultCode::MigrationStateChanged => "migration_state_changed".to_string(),
        WireFaultCode::MigrationResidualLag => "migration_residual_lag".to_string(),
        WireFaultCode::ReplicationDestinationBound => "replication_destination_bound".to_string(),
        WireFaultCode::ReplicationDestinationQuarantined => {
            "replication_destination_quarantined".to_string()
        }
        WireFaultCode::PendingCreationBarrier => "pending_creation_barrier".to_string(),
        WireFaultCode::IndexDrainInProgress => "index_drain_in_progress".to_string(),
        WireFaultCode::ServerShuttingDown => "server_shutting_down".to_string(),
        WireFaultCode::ResultTooLarge => "result_too_large".to_string(),
        WireFaultCode::SchemaMigrationInProgress => "schema_migration_in_progress".to_string(),
        WireFaultCode::SchemaMigrationInDoubt => "schema_migration_in_doubt".to_string(),
        WireFaultCode::SchemaMigrationChecksumMismatch => {
            "schema_migration_checksum_mismatch".to_string()
        }
        WireFaultCode::SchemaMigrationGap => "schema_migration_gap".to_string(),
        WireFaultCode::SchemaMigrationPredecessorMismatch => {
            "schema_migration_predecessor_mismatch".to_string()
        }
        WireFaultCode::SchemaMigrationFollowerReadOnly => {
            "schema_migration_follower_read_only".to_string()
        }
        WireFaultCode::SchemaMigrationDurabilityUnavailable => {
            "schema_migration_durability_unavailable".to_string()
        }
        WireFaultCode::SchemaMigrationPostconditionFailed => {
            "schema_migration_postcondition_failed".to_string()
        }
        WireFaultCode::SchemaMigrationIdentityMismatch => {
            "schema_migration_identity_mismatch".to_string()
        }
        WireFaultCode::SchemaMigrationOperationDeferred => {
            "schema_migration_operation_deferred".to_string()
        }
        WireFaultCode::ServerBusy => "server_busy".to_string(),
        WireFaultCode::UserExists => "user_exists".to_string(),
        WireFaultCode::TxNotFound => "tx_not_found".to_string(),
        WireFaultCode::TxTooLarge => "tx_too_large".to_string(),
        WireFaultCode::TxHandleConflict => "tx_handle_conflict".to_string(),
        WireFaultCode::Timeout => "timeout".to_string(),
        WireFaultCode::LockTimeout => "lock_timeout".to_string(),
        WireFaultCode::ReadOnlyReplica => "read_only_replica".to_string(),
        WireFaultCode::OnlineBackupFollowerReadOnly => {
            "online_backup_follower_read_only".to_string()
        }
        WireFaultCode::PermissionDenied => "permission_denied".to_string(),
        WireFaultCode::HmacRequired => "hmac_required".to_string(),
        WireFaultCode::HmacMismatch => "hmac_mismatch".to_string(),
        WireFaultCode::InvalidOwner => "invalid_owner".to_string(),
        WireFaultCode::BackupInvalidDestination => "backup_invalid_destination".to_string(),
        WireFaultCode::BackupIoError => "backup_io_error".to_string(),
        WireFaultCode::NestingTooDeep => "nesting_too_deep".to_string(),
        WireFaultCode::MissingRequired => "missing_required".to_string(),
        WireFaultCode::TypeMismatch => "type_mismatch".to_string(),
        WireFaultCode::OutOfRange => "out_of_range".to_string(),
        WireFaultCode::NotInEnum => "not_in_enum".to_string(),
        WireFaultCode::WrongLength => "wrong_length".to_string(),
        WireFaultCode::TooShort => "too_short".to_string(),
        WireFaultCode::TooLong => "too_long".to_string(),
        WireFaultCode::NullNotAllowed => "null_not_allowed".to_string(),
        WireFaultCode::BadFormat => "bad_format".to_string(),
        WireFaultCode::CompareViolation => "compare_violation".to_string(),
        WireFaultCode::FkRequiresIndex => "fk_requires_index".to_string(),
        WireFaultCode::UniqueRequiresIndex => "unique_requires_index".to_string(),
        WireFaultCode::RenameIndexFailed => "rename_index_failed".to_string(),
        WireFaultCode::CrossFamilyCollision => "cross_family_collision".to_string(),
        WireFaultCode::RepositoryReplaced => "repository_replaced".to_string(),
        WireFaultCode::GatewayOpDisallowed => "gateway_op_disallowed".to_string(),
        WireFaultCode::InvalidUsername => "invalid_username".to_string(),
        WireFaultCode::TxAlreadyOpen => "tx_already_open".to_string(),
        WireFaultCode::TxWrongDb => "tx_wrong_db".to_string(),
        WireFaultCode::TxWrongRepo => "tx_wrong_repo".to_string(),
        WireFaultCode::UnknownRepoScope => "unknown_repo_scope".to_string(),
        WireFaultCode::BufferConfigNoEffect => "buffer_config_no_effect".to_string(),
        WireFaultCode::CursorIdConflict => "cursor_id_conflict".to_string(),
        WireFaultCode::UnsupportedQueryVersion => "unsupported_query_version".to_string(),
        WireFaultCode::TransactionAborted => "transaction_aborted".to_string(),
        WireFaultCode::TxRollbackOnly => "tx_rollback_only".to_string(),
    }
}

/// Local `(code, message)` reconstruction for tests. Prose is not carried
/// by the fault; the message is rebuilt from the structured members: the
/// label, plus the refused wire member id when the fault names one
/// (task #2334: `invalid_request: member 13`). Never serialize this pair.
pub fn db_fault_parts(fault: &WireFault) -> (String, String) {
    let label = db_fault_label(fault);
    let message = match fault.grammar_member {
        Some(member) => format!("{label}: member {member}"),
        None => label.clone(),
    };
    (label, message)
}

/// Extract the wire member id a decode refusal names: the strict decoder's
/// structured `member <n>` context, or serde's `integer `<n>`` field-index
/// diagnostic. Digits only — untrusted body text is never echoed.
fn decode_member_hint(message: &str) -> Option<u64> {
    fn after_prefix(prefix: &str, message: &str) -> Option<u64> {
        let mut rest = message;
        while let Some(pos) = rest.find(prefix) {
            let after = &rest[pos + prefix.len()..];
            let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(n) = digits.parse::<u64>() {
                return Some(n);
            }
            rest = after;
        }
        None
    }
    after_prefix("member ", message).or_else(|| after_prefix("integer `", message))
}

/// The reply to a write a validator refused: the fault travels whole, with its
/// field path and nested faults.
pub fn validator_refusal_response(fault: &WireFault, message: &str) -> DbResponse {
    tracing::warn!(
        fault = fault.code.label(),
        cause = %message,
        "request refused by a structured fault",
    );
    DbResponse::Error {
        fault: Box::new(fault.clone()),
    }
}

/// Build the flat `WireFault` error response from the legacy string
/// classification. Free-text messages are NOT carried on the wire; when the
/// message names a refused wire member id, it is carried structurally in
/// fault member 8 (`grammar_member`), and the bound of a nesting refusal in
/// member 9 (`numeric_limit`).
pub fn db_error_response(code: impl Into<String>, message: impl std::fmt::Display) -> DbResponse {
    let message = message.to_string();
    let legacy_code = code.into();
    let mut grammar_member = decode_member_hint(&message);
    let fault_code = fault_code(&legacy_code);
    let mut numeric_limit = (fault_code == WireFaultCode::NestingTooDeep)
        .then(|| nesting_limit_in(&message))
        .flatten();
    // This refusal names the supported range: lowest in member 8, highest in
    // member 9.
    if fault_code == WireFaultCode::UnsupportedQueryVersion {
        let supported = crate::version::SUPPORTED_QUERY_LANG_VERSIONS;
        grammar_member = supported.iter().min().map(|v| u64::from(*v));
        numeric_limit = supported.iter().max().map(|v| u64::from(*v));
    }
    // CI-diagnosability without free text on the wire: every refusal logs
    // its classification, the refused member (when the decoder named one)
    // and the server-owned cause here, at warn, so a bare
    // `WireFault { code, .. }` on the client always has a matching line in
    // the server log.
    tracing::warn!(
        code = %legacy_code,
        fault = fault_code.label(),
        member = grammar_member,
        cause = %message,
        "request refused; classified as a wire fault",
    );
    DbResponse::Error {
        fault: Box::new(WireFault {
            grammar_member,
            numeric_limit,
            ..WireFault::code(fault_code)
        }),
    }
}
