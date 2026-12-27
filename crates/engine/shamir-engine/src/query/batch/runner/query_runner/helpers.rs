use std::sync::Arc;

use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::batch::{
    BatchLimits, LimitKind, TransactionAbortReason, TransactionInfo, TransactionStatus,
};
use shamir_query_types::read::{FieldId, IdPath, OpSlot};
use shamir_query_types::wire::{nesting_limit_in, WireFault, WireFaultCode};
use shamir_storage::error::DbError;
use shamir_storage::rejected_fault::RejectedFault;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::{new_map_wc, TMap};
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::batch::exec_scope::is_request_cancelled;
use crate::query::batch::{BatchError, QueryEntry};
use crate::query::filter::{FilterContext, Producers};
use crate::query::read::QueryResult;

pub(in crate::query::batch) fn is_typed_refusal(error: &BatchError) -> bool {
    match error {
        BatchError::WalOutcomeUnknown { .. } => true,
        BatchError::QueryError {
            alias,
            message,
            code,
        } => {
            alias.is_empty()
                && match code.as_deref() {
                    Some("unknown_table") => message == "table is unavailable",
                    Some("server_busy") => true,
                    _ => false,
                }
        }
        _ => false,
    }
}

/// Keep transactional body outcomes explicit across nested wrappers. The
/// server classifies these by typed shape (empty alias / variant) and renders
/// fixed server-owned text inside reserved headroom; rebuilding them with a
/// container alias destroys that classification and lets a tiny client
/// `max_result_size` mask them as `result_too_large`.
pub(in crate::query::batch) fn transactional_body_outcome_error(
    alias: &str,
    info: &shamir_query_types::batch::TransactionInfo,
    committed_iterations: Option<usize>,
) -> Option<BatchError> {
    let fault_text =
        |fault: &WireFault| format!("fault {} ({})", fault.code.label(), fault.code as u64);
    match info.status {
        TransactionStatus::Aborted => {
            let reason = info
                .reason
                .as_ref()
                .map(fault_text)
                .or_else(|| {
                    info.abort_reason()
                        .map(|r| format!("fault {} ({})", r.code().label(), r.as_u64()))
                })
                .unwrap_or_else(|| "transactional body aborted".to_owned());
            let code = info
                .abort_reason()
                .map(|reason| reason.code().label())
                .unwrap_or("transaction_aborted")
                .to_owned();
            match committed_iterations {
                Some(n) if n > 0 => Some(BatchError::query_coded(
                    alias,
                    "transaction_aborted",
                    format!(
                        "{reason} (abort code {code}; {n} earlier iteration(s) committed and are not rolled back)"
                    ),
                )),
                None => Some(BatchError::query_coded(
                    alias,
                    "transaction_aborted",
                    format!("{reason} (abort code {code})"),
                )),
                _ => Some(BatchError::query_coded(
                    alias,
                    code.as_str(),
                    reason.as_str(),
                )),
            }
        }
        TransactionStatus::Indeterminate => Some(match info.commit_version {
            Some(commit_version) => BatchError::WalOutcomeUnknown {
                alias: alias.to_string(),
                commit_version,
            },
            None => BatchError::query_coded(
                alias,
                "wal_requires_reopen",
                info.reason
                    .as_ref()
                    .or(info.error.as_ref())
                    .map(fault_text)
                    .unwrap_or_else(|| "transactional body commit outcome is unknown".to_owned()),
            ),
        }),
        TransactionStatus::Committed if info.error.is_some() => {
            let fault = info.error.as_ref();
            Some(BatchError::query_coded(
                alias,
                fault
                    .map(|fault| fault.code.label())
                    .unwrap_or("wal_durability"),
                fault
                    .map(fault_text)
                    .unwrap_or_else(|| "synced flush failed after commit".to_owned()),
            ))
        }
        TransactionStatus::Committed => None,
    }
}

/// Absolute, server-enforced ceiling on `ForEach` iteration count —
/// independent of whatever a client-supplied `BatchLimits.max_iterations`
/// claims. Closes a DoS gap: `max_iterations` is entirely client-supplied
/// wire data (#666), so a client could otherwise set it to `usize::MAX`
/// and defeat the gate for a `ForEach` with a dynamic (non-literal-array)
/// `over` source, whose iteration count the plan-time `virtual_units`
/// check (`BatchPlanner::plan`) cannot see ahead of time.
pub(crate) const ABSOLUTE_MAX_FOR_EACH_ITERATIONS: usize = 100_000;

/// The effective `max_iterations` gate value for a `ForEach` body's
/// `limits` — the client-supplied value, clamped down to the server's
/// absolute ceiling (`ABSOLUTE_MAX_FOR_EACH_ITERATIONS`). A `min`, never a
/// replacement: a client-supplied value BELOW the ceiling is respected
/// unchanged (#653 behavior preserved), only a value AT OR ABOVE the
/// ceiling is clamped down (#666).
pub(crate) fn effective_max_iterations(limits: &BatchLimits) -> usize {
    limits.max_iterations.min(ABSOLUTE_MAX_FOR_EACH_ITERATIONS)
}

/// Build resolved_refs map containing only DataFlow-provenance dependencies.
///
/// `after`-only edges (`EdgeKind::Explicit`) are ordering hints, NOT data
/// access grants — they must NOT leak the referenced alias's result into
/// the dependent op's `FilterContext`. Only edges with a real `$query`
/// reference (`EdgeKind::DataFlow` or `EdgeKind::Both`) resolve to data.
pub(in crate::query::batch) fn build_resolved_refs(
    all_results: &TMap<OpSlot, QueryResult>,
    provenance: Option<&TMap<OpSlot, shamir_query_types::batch::EdgeKind>>,
) -> TMap<OpSlot, QueryResult> {
    let cap = provenance.map_or(0, |p| p.len());
    let mut refs = new_map_wc(cap);
    if let Some(provenance) = provenance {
        for (dep_slot, kind) in provenance {
            if !kind.is_data_flow() {
                continue;
            }
            if let Some(result) = all_results.get(dep_slot) {
                refs.insert(*dep_slot, result.clone());
            }
        }
    }
    refs
}

/// Build the "did not run" [`QueryResult`] for a skipped alias (Epic03/B,
/// #645) — own `when` evaluated `false`, or cascaded from a skipped
/// `DataFlow`/`Both`-provenance dependency (ADR Decision 2/4). Empty
/// records/stats/pagination/value/explain, `skipped: true` — recognizably
/// empty-but-explicit, distinct from "0 rows matched" (`skipped: false`,
/// `stats: Some(..)`) and from "filtered by `return_only`" (alias absent
/// from `results` entirely, unrelated to this flag).
pub(in crate::query::batch) fn skipped_query_result() -> QueryResult {
    QueryResult::skipped()
}

/// True if `alias`'s dependencies (per `provenance`) contain at least one
/// `DataFlow`/`Both`-provenance edge onto an already-skipped result in
/// `all_results`.
///
/// `Explicit`-only (`after`) edges do NOT cascade — pure ordering, no data
/// access, per Epic01/A's already-shipped invariant (see
/// `build_resolved_refs`'s doc comment above). Only edges that actually
/// grant data access propagate a skip: if `B` never observes `A`'s result
/// (a plain `after` edge), `B` running or not running is independent of
/// whether `A` ran.
fn has_skipped_data_flow_dep(
    all_results: &TMap<OpSlot, QueryResult>,
    provenance: Option<&TMap<OpSlot, shamir_query_types::batch::EdgeKind>>,
) -> bool {
    let Some(provenance) = provenance else {
        return false;
    };
    provenance.iter().any(|(dep_slot, kind)| {
        kind.is_data_flow() && all_results.get(dep_slot).is_some_and(|r| r.skipped)
    })
}

/// Decide whether `entry` should be skipped for this stage, and return the
/// skip result if so.
///
/// Precedence (documented decision — the ADR does not state this
/// explicitly, so Phase B fixes it here): **cascade wins over the entry's
/// own `when`.** If a real data dependency was skipped, the current op's
/// inputs are already missing/undefined (a `$query` ref onto a skipped
/// alias would resolve to nothing) — evaluating the op's own `when` against
/// an incomplete `resolved_refs` would be evaluating a condition over data
/// that was never produced, not a meaningful "did the branch's guard hold"
/// check. So cascade is checked FIRST and short-circuits before compiling
/// or evaluating `entry.when` at all.
pub(in crate::query::batch) fn resolve_skip(
    entry: &QueryEntry,
    all_results: &TMap<OpSlot, QueryResult>,
    provenance: Option<&TMap<OpSlot, shamir_query_types::batch::EdgeKind>>,
    resolved_refs: &TMap<OpSlot, QueryResult>,
    params: &TMap<u64, QueryValue>,
    scalars: ScalarResolver,
    producers: Option<Arc<Producers>>,
) -> bool {
    // Cascade: a genuine (DataFlow/Both) dependency was itself skipped.
    // Takes precedence over the entry's own `when` — see this function's
    // doc comment above for the rationale (undocumented in the ADR;
    // decided here since a skipped dependency means this op's inputs are
    // already missing, so evaluating its own `when` would be evaluating a
    // condition over data that was never produced).
    if has_skipped_data_flow_dep(all_results, provenance) {
        return true;
    }

    let Some(filter) = &entry.when else {
        return false;
    };

    // Evaluate `when` against an empty synthetic record via a scratch
    // interner — `when` has no per-row context (ADR Decision 1): only
    // `$query`/`$fn`/`$param`/literals are meaningful inside a `when`
    // filter (no `FieldRef` support needed/meaningful), and
    // `InnerValue::Null`'s `RecordRef` impl is exactly the "no field data"
    // record already used for sub-batch `bind` resolution (see
    // `QueryRunner::run`'s `dummy_record` below). A fresh `Interner::new()`
    // is correct here (not the table's real interner) for the same reason
    // the bind-resolution path uses one: any field path in `when` folds to
    // `FilterNode::True`/`False` regardless of which interner is used,
    // since no field ever actually resolves against a real record.
    let scratch = Interner::new();
    let ctx = FilterContext::new(&scratch, resolved_refs)
        .with_scalars(scalars)
        .with_params(params)
        .with_producers(producers);
    let node = crate::query::filter::compile_filter(filter, &scratch);
    !node.matches(&InnerValue::Null, &ctx)
}

pub(in crate::query::batch) fn skip_or_abort(
    entry: &QueryEntry,
    alias: &str,
    skipped: bool,
) -> Result<bool, BatchError> {
    if skipped && entry.abort_on_skip {
        return Err(BatchError::query_coded(
            alias,
            "skip_aborted",
            "entry skipped under abort_on_skip",
        ));
    }
    Ok(skipped)
}

/// [`plan_abort_reason`] as a fault; a nesting refusal also names its bound,
/// a validator refusal travels whole.
pub(in crate::query::batch) fn plan_abort_fault(error: &BatchError) -> WireFault {
    if let BatchError::Rejected { fault, .. } = error {
        return (**fault).clone();
    }
    let mut fault = plan_abort_reason(error).fault();
    if fault.code == WireFaultCode::NestingTooDeep {
        fault.numeric_limit = nesting_limit_in(&error.to_string());
    }
    fault
}

/// Closed numeric classification of a plan-stage abort: every stable
/// batch-error code keeps its one-to-one abort reason (FK1 §15); only an
/// unregistered private failure falls back to the fixed safe `Internal`.
pub(in crate::query::batch) fn plan_abort_reason(error: &BatchError) -> TransactionAbortReason {
    match error {
        BatchError::Cancelled => TransactionAbortReason::Cancelled,
        BatchError::WalOutcomeUnknown { .. } => TransactionAbortReason::WalOutcomeUnknown,
        BatchError::AsOfVisibilityTimeout { .. } => TransactionAbortReason::AsOfVisibilityTimeout,
        BatchError::ResyncRequired { .. } => TransactionAbortReason::ResyncRequired,
        BatchError::Rejected { fault, .. } => TransactionAbortReason::from_code(fault.code),
        BatchError::CrossRepoNotSupported { .. } => TransactionAbortReason::UnsupportedOperation,
        BatchError::CursorExpired { .. } => TransactionAbortReason::CursorExpired,
        BatchError::CursorLimitExceeded { .. } => TransactionAbortReason::CursorLimitExceeded,
        BatchError::CursorPageTooLarge { .. } => TransactionAbortReason::CursorPageTooLarge,
        BatchError::CursorTemporalNotSupported => {
            TransactionAbortReason::CursorTemporalNotSupported
        }
        BatchError::CursorWithVersionNotSupported => TransactionAbortReason::UnsupportedOperation,
        BatchError::CursorNotFound { .. } => TransactionAbortReason::CursorNotFound,
        // Result-bytes ceilings are a distinct wire fault, not a validation
        // refusal (#FK1 §15): a tiny client `max_result_size` must surface as
        // `result_too_large`, not collapse into `validation`.
        BatchError::LimitExceeded {
            kind: LimitKind::ResultBytes,
            ..
        } => TransactionAbortReason::ResultTooLarge,
        BatchError::NestingTooDeep { .. }
        | BatchError::LimitExceeded {
            kind: LimitKind::Depth,
            ..
        } => TransactionAbortReason::NestingTooDeep,
        BatchError::LimitExceeded { .. }
        | BatchError::TooManyQueries { .. }
        | BatchError::CircularDependency { .. }
        | BatchError::TooDeep { .. }
        | BatchError::UnknownAlias { .. }
        | BatchError::TooManyIterations { .. }
        | BatchError::InvalidWhenFilter { .. }
        | BatchError::InvalidCondCondition { .. }
        | BatchError::InvalidPageSize { .. } => TransactionAbortReason::Validation,
        BatchError::Timeout { .. } | BatchError::ExecutionTimedOut { .. } => {
            TransactionAbortReason::Timeout
        }
        BatchError::LockTimeout { .. } => TransactionAbortReason::LockTimeout,
        BatchError::QueryError { code, .. } => {
            let Some(code) = code.as_deref() else {
                log::warn!(
                    "uncoded batch query error on a plan-stage abort ({error}); mapping to the safe `internal` wire fault"
                );
                return TransactionAbortReason::Internal;
            };
            let mapped = match code {
                "skip_aborted" => Some(TransactionAbortReason::SkipAborted),
                "fk_restrict"
                | "fk_actions"
                | "fk_on_update"
                | "fk_violation"
                | "fk_cascade_depth"
                | "set_null_requires_nullable" => Some(TransactionAbortReason::FkViolation),
                "call_in_tx_not_supported" | "nested_tx_not_supported" => {
                    Some(TransactionAbortReason::CallInTxNotSupported)
                }
                "unique_violation" => Some(TransactionAbortReason::UniqueViolation),
                "unbound_param" => Some(TransactionAbortReason::UnboundParam),
                "access_denied" => Some(TransactionAbortReason::AccessDenied),
                "wal_durability" => Some(TransactionAbortReason::WalDurability),
                "wal_requires_reopen" | "repo_requires_reopen" | "reopen_required" => {
                    Some(TransactionAbortReason::WalRequiresReopen)
                }
                "wal_outcome_unknown" => Some(TransactionAbortReason::WalOutcomeUnknown),
                "wal_retention_exceeded" => Some(TransactionAbortReason::WalRetentionExceeded),
                "commit_admission_refused" => Some(TransactionAbortReason::CommitAdmissionRefused),
                "version_conflict" => Some(TransactionAbortReason::VersionConflict),
                "tx_conflict" => Some(TransactionAbortReason::TxConflict),
                "cancelled" => Some(TransactionAbortReason::Cancelled),
                "table_migrating" => Some(TransactionAbortReason::MigrationFrozen),
                "tx_expired" => Some(TransactionAbortReason::TxExpired),
                "as_of_future_version" => Some(TransactionAbortReason::AsOfFutureVersion),
                "as_of_below_history_floor" => Some(TransactionAbortReason::AsOfBelowHistoryFloor),
                "as_of_reopen_required" => Some(TransactionAbortReason::AsOfReopenRequired),
                "visibility_future_version" => {
                    Some(TransactionAbortReason::VisibilityFutureVersion)
                }
                "visibility_wait_invalid" => Some(TransactionAbortReason::VisibilityWaitInvalid),
                "write_committed_visibility_pending" => {
                    Some(TransactionAbortReason::WriteCommittedVisibilityPending)
                }
                "resync_required"
                | "ephemeral_backend_requires_completed_reseed"
                | "seed_incomplete_install"
                | "seed_source_regression" => Some(TransactionAbortReason::ResyncRequired),
                "as_of_visibility_timeout" => Some(TransactionAbortReason::AsOfVisibilityTimeout),
                "unique_retry_visibility_wait_timeout" => {
                    Some(TransactionAbortReason::AsOfVisibilityTimeout)
                }
                "invalid_request" => Some(TransactionAbortReason::InvalidRequest),
                "batch_table_ref" => Some(TransactionAbortReason::InvalidRequest),
                "unknown_field_id" => Some(TransactionAbortReason::UnknownFieldId),
                "dictionary_mismatch" => Some(TransactionAbortReason::DictionaryMismatch),
                "interner_quota_exceeded" => Some(TransactionAbortReason::InternerQuotaExceeded),
                "bad_slot" => Some(TransactionAbortReason::BadSlot),
                "conflicting_binding" | "seed_competing_owner" | "seed_conflicting_binding" => {
                    Some(TransactionAbortReason::ConflictingBinding)
                }
                "missing_binding" => Some(TransactionAbortReason::MissingBinding),
                "ambiguous_output" => Some(TransactionAbortReason::AmbiguousOutput),
                "unsupported_operation" => Some(TransactionAbortReason::UnsupportedOperation),
                "multi_repo_subscriptions_not_supported"
                | "subscription_filter_unsupported_operator"
                | "fk_nested_path_write_unsupported"
                | "fk_update_unsupported_new_value"
                | "cursor_with_version_not_supported" => {
                    Some(TransactionAbortReason::UnsupportedOperation)
                }
                "cursor_expired" => Some(TransactionAbortReason::CursorExpired),
                "cursor_limit_exceeded" => Some(TransactionAbortReason::CursorLimitExceeded),
                "cursor_page_too_large" => Some(TransactionAbortReason::CursorPageTooLarge),
                "cursor_temporal_not_supported" => {
                    Some(TransactionAbortReason::CursorTemporalNotSupported)
                }
                "unknown_table" | "table_not_found" => {
                    // M1.2: only the missing-table label maps to UnknownTable;
                    // malformed-reference labels above stay InvalidRequest.
                    Some(TransactionAbortReason::UnknownTable)
                }
                "malformed_marker" | "validation" => Some(TransactionAbortReason::Validation),
                "unknown_db" => Some(TransactionAbortReason::UnknownDb),
                "unknown_repo" => Some(TransactionAbortReason::UnknownRepo),
                "cursor_not_found" => Some(TransactionAbortReason::CursorNotFound),
                "not_found" => Some(TransactionAbortReason::NotFound),
                "exists" | "already_exists" => Some(TransactionAbortReason::AlreadyExists),
                "still_referenced" => Some(TransactionAbortReason::StillReferenced),
                "missing_required" => Some(TransactionAbortReason::MissingRequired),
                "type_mismatch" => Some(TransactionAbortReason::TypeMismatch),
                "out_of_range" => Some(TransactionAbortReason::OutOfRange),
                "not_in_enum" => Some(TransactionAbortReason::NotInEnum),
                "wrong_length" => Some(TransactionAbortReason::WrongLength),
                "too_short" => Some(TransactionAbortReason::TooShort),
                "too_long" => Some(TransactionAbortReason::TooLong),
                "null_not_allowed" => Some(TransactionAbortReason::NullNotAllowed),
                "bad_format" => Some(TransactionAbortReason::BadFormat),
                "compare_violation" => Some(TransactionAbortReason::CompareViolation),
                "fk_requires_index" => Some(TransactionAbortReason::FkRequiresIndex),
                "unique_requires_index" => Some(TransactionAbortReason::UniqueRequiresIndex),
                "online_export_not_found" => Some(TransactionAbortReason::OnlineExportNotFound),
                "online_export_unavailable" => {
                    Some(TransactionAbortReason::OnlineExportUnavailable)
                }
                "online_export_already_running" => {
                    Some(TransactionAbortReason::OnlineExportAlreadyRunning)
                }
                "online_export_scope_unavailable" => {
                    Some(TransactionAbortReason::OnlineExportScopeUnavailable)
                }
                "backup_already_running" => Some(TransactionAbortReason::BackupAlreadyRunning),
                "backup_unavailable" => Some(TransactionAbortReason::BackupUnavailable),
                "migration_restart_required" => {
                    Some(TransactionAbortReason::MigrationRestartRequired)
                }
                "migration_state_changed" => Some(TransactionAbortReason::MigrationStateChanged),
                "migration_residual_lag" => Some(TransactionAbortReason::MigrationResidualLag),
                "replication_destination_bound" => {
                    Some(TransactionAbortReason::ReplicationDestinationBound)
                }
                "replication_destination_quarantined" => {
                    Some(TransactionAbortReason::ReplicationDestinationQuarantined)
                }
                "pending_creation_barrier" => Some(TransactionAbortReason::PendingCreationBarrier),
                "index_drain_in_progress" => Some(TransactionAbortReason::IndexDrainInProgress),
                "auth_failed" | "denied_repo" | "tx_forbidden" | "export_scope_denied" => {
                    Some(TransactionAbortReason::AccessDenied)
                }
                "bad_schema"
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
                | "seed_bookmark_overflow" => Some(TransactionAbortReason::Validation),
                "nesting_too_deep" => Some(TransactionAbortReason::NestingTooDeep),
                "schema_migration_in_progress" => {
                    Some(TransactionAbortReason::SchemaMigrationInProgress)
                }
                "schema_migration_in_doubt" => Some(TransactionAbortReason::SchemaMigrationInDoubt),
                "schema_migration_checksum_mismatch" => {
                    Some(TransactionAbortReason::SchemaMigrationChecksumMismatch)
                }
                "schema_migration_gap" => Some(TransactionAbortReason::SchemaMigrationGap),
                "schema_migration_predecessor_mismatch" => {
                    Some(TransactionAbortReason::SchemaMigrationPredecessorMismatch)
                }
                "schema_migration_follower_read_only" => {
                    Some(TransactionAbortReason::SchemaMigrationFollowerReadOnly)
                }
                "schema_migration_durability_unavailable" => {
                    Some(TransactionAbortReason::SchemaMigrationDurabilityUnavailable)
                }
                "schema_migration_postcondition_failed" => {
                    Some(TransactionAbortReason::SchemaMigrationPostconditionFailed)
                }
                "schema_migration_identity_mismatch" => {
                    Some(TransactionAbortReason::SchemaMigrationIdentityMismatch)
                }
                "schema_migration_operation_deferred" => {
                    Some(TransactionAbortReason::SchemaMigrationOperationDeferred)
                }
                "not_supported"
                | "online_export_not_configured"
                | "atomic_batch_unsupported"
                | "unsupported_field"
                | "experimental_feature_disabled"
                | "online_export_unsupported" => Some(TransactionAbortReason::UnsupportedOperation),
                "internal"
                | "internal_error"
                | "encode_error"
                | "persist_failed"
                | "cascade_drop_failed"
                | "seed_upstream_unavailable"
                | "seed_storage_failure"
                | "migration_start_error"
                | "migration_cutover_error"
                | "subscription_catalogue_invalid" => Some(TransactionAbortReason::Internal),
                "server_shutting_down" => Some(TransactionAbortReason::ServerShuttingDown),
                "server_busy" => Some(TransactionAbortReason::ServerBusy),
                "user_exists" => Some(TransactionAbortReason::UserExists),
                "tx_not_found" => Some(TransactionAbortReason::TxNotFound),
                "tx_too_large" => Some(TransactionAbortReason::TxTooLarge),
                "tx_rollback_only" => Some(TransactionAbortReason::TxRollbackOnly),
                "tx_handle_conflict" => Some(TransactionAbortReason::TxHandleConflict),
                "timeout" => Some(TransactionAbortReason::Timeout),
                "lock_timeout" => Some(TransactionAbortReason::LockTimeout),
                "read_only_replica" => Some(TransactionAbortReason::ReadOnlyReplica),
                "online_backup_follower_read_only" => {
                    Some(TransactionAbortReason::OnlineBackupFollowerReadOnly)
                }
                "permission_denied" => Some(TransactionAbortReason::PermissionDenied),
                "hmac_required" => Some(TransactionAbortReason::HmacRequired),
                "hmac_mismatch" => Some(TransactionAbortReason::HmacMismatch),
                "invalid_owner" => Some(TransactionAbortReason::InvalidOwner),
                "backup_invalid_destination" => {
                    Some(TransactionAbortReason::BackupInvalidDestination)
                }
                "backup_io_error" => Some(TransactionAbortReason::BackupIoError),
                "result_too_large" => Some(TransactionAbortReason::ResultTooLarge),
                // Any other label of a code of its own.
                label => WireFaultCode::from_label(label).map(TransactionAbortReason::from_code),
            };
            match mapped {
                Some(reason) => reason,
                None => {
                    log::warn!(
                        "unregistered batch-error code {code:?} on a plan-stage abort ({error}); mapping to the safe `internal` wire fault"
                    );
                    TransactionAbortReason::Internal
                }
            }
        }
    }
}

/// Typed abort reason for a failed `DbError` at a write/commit boundary.
fn db_error_abort_reason(error: &shamir_storage::error::DbError) -> Option<TransactionAbortReason> {
    match error {
        DbError::Validation(_) | DbError::ValidatorRejected(_) | DbError::ValidatorInvalid(_) => {
            Some(TransactionAbortReason::Validation)
        }
        DbError::DuplicateKey(_) => Some(TransactionAbortReason::UniqueViolation),
        DbError::Conflict(_) => Some(TransactionAbortReason::TxConflict),
        DbError::VersionConflict(_) => Some(TransactionAbortReason::VersionConflict),
        DbError::Storage(_) | DbError::Io(_) => Some(TransactionAbortReason::WalDurability),
        DbError::RepoRequiresReopen(_) => Some(TransactionAbortReason::WalRequiresReopen),
        DbError::MigrationFrozen { .. } => Some(TransactionAbortReason::MigrationFrozen),
        DbError::InternerQuotaExceeded { .. } => {
            Some(TransactionAbortReason::InternerQuotaExceeded)
        }
        DbError::AsOfFutureVersion { .. } => Some(TransactionAbortReason::AsOfFutureVersion),
        DbError::AsOfBelowHistoryFloor { .. } => {
            Some(TransactionAbortReason::AsOfBelowHistoryFloor)
        }
        DbError::AsOfReopenRequired { .. } => Some(TransactionAbortReason::AsOfReopenRequired),
        DbError::VisibilityFutureVersion { .. } => {
            Some(TransactionAbortReason::VisibilityFutureVersion)
        }
        DbError::VisibilityWaitInvalid { .. } => {
            Some(TransactionAbortReason::VisibilityWaitInvalid)
        }
        DbError::WriteCommittedVisibilityPending { .. } => {
            Some(TransactionAbortReason::WriteCommittedVisibilityPending)
        }
        DbError::AsOfVisibilityTimeout { .. } => {
            Some(TransactionAbortReason::AsOfVisibilityTimeout)
        }
        DbError::ResyncRequired { .. } => Some(TransactionAbortReason::ResyncRequired),
        DbError::NotFound(_) => Some(TransactionAbortReason::NotFound),
        DbError::IndexDrainInProgress(_) => Some(TransactionAbortReason::IndexDrainInProgress),
        DbError::ReplicationDestinationBound { .. } => {
            Some(TransactionAbortReason::ReplicationDestinationBound)
        }
        DbError::ReplicationDestinationQuarantined { .. } => {
            Some(TransactionAbortReason::ReplicationDestinationQuarantined)
        }
        DbError::AtomicBatchUnsupported(_) => Some(TransactionAbortReason::UnsupportedOperation),
        DbError::NestingTooDeep { .. } => Some(TransactionAbortReason::NestingTooDeep),
        DbError::TransactionTooLarge { .. } => Some(TransactionAbortReason::TxTooLarge),
        _ => None,
    }
}

/// Stable wire code string for a `DbError` mapped at a write/commit boundary.
fn db_error_code(error: &DbError) -> Option<String> {
    match db_error_abort_reason(error) {
        Some(reason) => Some(reason.code().label().to_owned()),
        None => error.code().map(str::to_owned),
    }
}

/// [`write_error`], with a cancelled request told apart.
pub(super) fn row_error(alias: &str, error: &DbError) -> BatchError {
    if is_request_cancelled(error) {
        return BatchError::Cancelled;
    }
    if let DbError::Io(io) = error {
        if let Some(refusal) = io.get_ref().and_then(|e| e.downcast_ref::<BatchError>()) {
            return refusal.clone();
        }
    }
    write_error(alias, error)
}

/// The batch error of a failed write stage: a validator refusal keeps its
/// faults, any other failure its code.
pub(in crate::query::batch) fn write_error(alias: &str, error: &DbError) -> BatchError {
    match error {
        DbError::ValidatorRejected(refusals) => BatchError::Rejected {
            alias: alias.to_string(),
            message: error.to_string(),
            fault: Box::new(validator_fault(refusals)),
        },
        _ => BatchError::QueryError {
            alias: alias.to_string(),
            message: error.to_string(),
            code: db_error_code(error),
        },
    }
}

/// One refusal as it is; several as nested faults under their common code,
/// else `validation`.
fn validator_fault(refusals: &[RejectedFault]) -> WireFault {
    let mut leaves: Vec<WireFault> = refusals.iter().map(refusal_leaf).collect();
    if leaves.len() == 1 {
        return leaves.remove(0);
    }
    let code = match leaves.split_first() {
        Some((first, rest)) if rest.iter().all(|leaf| leaf.code == first.code) => first.code,
        _ => WireFaultCode::Validation,
    };
    WireFault::nested(code, leaves)
}

/// A WASM validator names any code, so only rule refusals surface: none of them
/// can claim a failure that a client retries.
fn refusal_leaf(refusal: &RejectedFault) -> WireFault {
    let code = match WireFaultCode::from_number(refusal.code) {
        Some(
            code @ (WireFaultCode::UniqueViolation
            | WireFaultCode::FkViolation
            | WireFaultCode::MissingRequired
            | WireFaultCode::TypeMismatch
            | WireFaultCode::OutOfRange
            | WireFaultCode::NotInEnum
            | WireFaultCode::WrongLength
            | WireFaultCode::TooShort
            | WireFaultCode::TooLong
            | WireFaultCode::NullNotAllowed
            | WireFaultCode::BadFormat
            | WireFaultCode::CompareViolation),
        ) => code,
        _ => WireFaultCode::Validation,
    };
    let path = IdPath::new(
        refusal
            .path
            .iter()
            .copied()
            .filter_map(FieldId::new)
            .collect(),
    );
    WireFault {
        repo: refusal.repo,
        path: path.filter(|_| refusal.repo.is_some()),
        ..WireFault::code(code)
    }
}

/// Convert a failed commit into `TransactionInfo`, upgrading storage
/// classifications (`DbError::Storage`/`Io`, left uncoded by
/// `DbError::code()`) to their closed numeric abort reasons instead of
/// collapsing a disk/WAL write failure into `Internal`.
pub(in crate::query::batch) fn commit_error_transaction_info(
    error: crate::tx::CommitError,
    tx_id: u64,
    snapshot_version: u64,
) -> TransactionInfo {
    let storage_reason = match &error {
        crate::tx::CommitError::Storage(db) => db_error_abort_reason(db),
        _ => None,
    };
    let info = error.into_transaction_info(tx_id, snapshot_version);
    match storage_reason {
        Some(reason) if !info.is_committed() => TransactionInfo::aborted_reason(tx_id, reason),
        _ => info,
    }
}
