//! Application-schema migration admin dispatcher arm (release-1 R1c).
//!
//! Implements the `ApplicationSchema` admission entry of
//! [`SchemaMigrationAdminOp`]: authorize `Read` (status), `Manage` (plan and
//! apply) on the database (design §5.2), then delegate to the topical
//! handlers in this folder. Status resolves the serving database's stable
//! identity and reads the durable journal through the step-2a `SystemStore`
//! API; plan (step 2b-2) validates an ordered submission against the applied
//! prefix; apply (step 2b-3a) is journaled, fenced and postcondition-checked
//! in `apply.rs`.
//!
//! §5.3 error mapping lives in `plan::map_store_error` only —
//! application-schema codes stay distinguishable from the online
//! storage-move errors.

use shamir_query_types::admin::types::schema_migration::{
    canonical_body_checksum_with, SchemaMigrationAdminOp, SchemaMigrationAppliedEntry,
    SchemaMigrationChecksumValidation, SchemaMigrationErrorCode, SchemaMigrationInFlight,
    SchemaMigrationStatusRequest, SchemaMigrationStatusResult, SchemaMigrationTarget,
};

use crate::access::{Action, ResourcePath};
use crate::query::batch::{BatchError, BatchOp};
use crate::query::read::{QueryRecord, QueryResult};
use crate::shamir_db::system_store::{DatabaseIdentity, JournalEventKind, MigrationHistory};

use super::super::admin_dispatch::ShamirAdminExecutor;
use super::dictionaries::body_dictionaries;
use super::plan::map_store_error;

impl ShamirAdminExecutor {
    pub(in crate::shamir_db::execute) async fn handle_application_schema(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::ApplicationSchema(op) = batch_op else {
            unreachable!("handle_application_schema called with a non-ApplicationSchema op");
        };
        match op {
            SchemaMigrationAdminOp::ApplicationSchemaStatus(request) => {
                self.authorize_database_read().await?;
                self.status_result(request).await
            }
            SchemaMigrationAdminOp::ApplicationSchemaPlan(request) => {
                super::plan::authorize_database_manage(self).await?;
                // Box::pin keeps the plan future out of this dispatcher's
                // own stack frame (Windows debug-build overflow, 2026-11-17).
                Box::pin(super::plan::plan_application_schema(self, request)).await
            }
            SchemaMigrationAdminOp::ApplyApplicationSchemaMigration(request) => {
                // §5.2 admission order starts with `Manage` on the database
                // through the normal access path; everything else (identity,
                // checksum, predecessor, fence, preflights) holds inside the
                // apply handler before any effect. Box::pin keeps the apply
                // future — which awaits many DDL handlers — out of this
                // dispatcher's own stack frame (same Windows debug-build
                // overflow mechanism as the plan arm).
                super::plan::authorize_database_manage(self).await?;
                Box::pin(super::apply::apply_application_schema(self, request)).await
            }
        }
    }

    /// §5.2 authorization: `Read` on the database, through the normal
    /// `authorize_access` path — no bypass — before any journal byte is read.
    async fn authorize_database_read(&self) -> Result<(), BatchError> {
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::database(self.db_name.clone()),
                Action::Read,
            )
            .await
            .map_err(|error| BatchError::QueryError {
                alias: String::new(),
                message: error.to_string(),
                code: Some("access_denied".to_string()),
            })
    }

    /// Read identity + history through the step-2a API and encode the typed
    /// status result as the admin record. The wire field names mirror the
    /// serde names of `SchemaMigrationStatusResult`.
    async fn status_result(
        &self,
        request: &SchemaMigrationStatusRequest,
    ) -> Result<QueryResult, BatchError> {
        let store = self.shamir.system_store();
        let serving = store
            .schema_migration_identity(&self.db_name)
            .await
            .map_err(map_store_error)?;
        let target = DatabaseIdentity(request.target.database_identity);
        if target != serving {
            return Ok(typed_status(StatusOutcome {
                protocol_version: request.protocol_version,
                identity: serving,
                history: None,
                checksum_validation: SchemaMigrationChecksumValidation::NotChecked,
                error: Some(SchemaMigrationErrorCode::SchemaMigrationIdentityMismatch),
            }));
        }
        let history = store
            .read_schema_migration_history(serving)
            .await
            .map_err(map_store_error)?;
        // Migration admission classification shared with plan and apply: a
        // live/reserved runner or foreign Lifecycle reservation reports
        // in progress; a retained marker or owned journal tail reports doubt.
        let error = match self
            .shamir
            .schema_migration_admission_state_code(serving, &history)
        {
            Some("schema_migration_in_progress") => {
                Some(SchemaMigrationErrorCode::SchemaMigrationInProgress)
            }
            Some(_) => Some(SchemaMigrationErrorCode::SchemaMigrationInDoubt),
            None => None,
        };
        let checksum_validation =
            validate_last_applied_checksum(&self.shamir, &self.db_name, &history).await;
        let outcome = StatusOutcome {
            protocol_version: request.protocol_version,
            identity: serving,
            history: Some(&history),
            checksum_validation,
            error,
        };
        Ok(typed_status(outcome))
    }
}

/// The ONE shared state classification of STATUS, PLAN and fresh APPLY
/// (brief 87, item 4). The migration-only process-local observer maps a
/// live/reserved runner or foreign Lifecycle reservation to
/// `schema_migration_in_progress`, a retained marker to
/// `schema_migration_in_doubt`. A vacant slot falls through to durable
/// history: unresolved events and an Applied tail without FenceReleased both
/// report in doubt. A matching unresolved resume still gets the identity and
/// checksum checks in APPLY, and a matching Applied-tail retry keeps its
/// atomic reserve/release path.
pub(super) fn schema_migration_state_code(
    fence_refusal: Option<&'static str>,
    history: &MigrationHistory,
) -> Option<&'static str> {
    match fence_refusal {
        Some(code @ ("schema_migration_in_progress" | "schema_migration_in_doubt")) => Some(code),
        _ if history.in_doubt => Some("schema_migration_in_doubt"),
        // An `Applied` tail without `FenceReleased` durably owns the fence.
        // After a visible release the LAST event is `FenceReleased`, so the
        // tail comparison cannot confuse the released case (unlike
        // `current_status`, which stays `Applied` once anything was applied).
        _ => history
            .events
            .last()
            .is_some_and(|event| event.kind == JournalEventKind::Applied)
            .then_some("schema_migration_in_doubt"),
    }
}

/// Wrap the assembled status outcome as the typed reply-record DTO (reply
/// id 7). The carrier's mode-aware serializer selects the numeric envelope,
/// while its named serializer preserves the pre-existing status projection
/// byte-for-byte (bin checksums, snake_case verdicts and error codes,
/// additive `fence_generation` / `applied` keys).
fn typed_status(outcome: StatusOutcome<'_>) -> QueryResult {
    let (last_applied_id, last_applied_ordinal, last_applied_checksum, in_flight) =
        match outcome.history {
            Some(history) => applied_fields(history, outcome.error.is_some()),
            None => (None, 0, None, None),
        };
    let (fence_generation, applied) = match outcome.history {
        Some(history) => (durable_fence_generation(history), applied_entries(history)),
        None => (0, Vec::new()),
    };
    QueryResult {
        records: vec![QueryRecord::TypedReply(Box::new(
            shamir_query_types::read::TypedReplyDto::SchemaMigrationStatusResult(
                SchemaMigrationStatusResult {
                    protocol_version: outcome.protocol_version,
                    target: SchemaMigrationTarget {
                        database_identity: outcome.identity.0,
                    },
                    last_applied_id,
                    last_applied_ordinal,
                    last_applied_checksum,
                    checksum_validation: outcome.checksum_validation,
                    in_flight,
                    error: outcome.error,
                    fence_generation,
                    applied,
                },
            ),
        ))],
        ..QueryResult::default()
    }
}

/// The assembled status outcome before wire encoding; tests-free internal
/// view keeping [`typed_status`] total.
struct StatusOutcome<'a> {
    protocol_version: u16,
    identity: DatabaseIdentity,
    history: Option<&'a MigrationHistory>,
    checksum_validation: SchemaMigrationChecksumValidation,
    error: Option<SchemaMigrationErrorCode>,
}

/// Recompute the canonical checksum of the last applied migration's stored
/// body and compare it with the recorded applied checksum (§5.2: checksum
/// verification is server-side; the status request carries no trusted data).
async fn validate_last_applied_checksum(
    shamir: &crate::ShamirDb,
    db_name: &str,
    history: &MigrationHistory,
) -> SchemaMigrationChecksumValidation {
    let Some(applied) = history.applied.last() else {
        return SchemaMigrationChecksumValidation::NotChecked;
    };
    let body = history
        .events
        .iter()
        .rev()
        .find(|event| {
            event.migration.id == applied.migration.id && event.kind == JournalEventKind::Started
        })
        .and_then(|event| event.body.as_ref());
    let Some(body) = body else {
        return SchemaMigrationChecksumValidation::MissingBody;
    };
    let dictionaries = body_dictionaries(shamir, db_name, body).await;
    match canonical_body_checksum_with(body, &dictionaries) {
        Ok(checksum) if checksum == applied.checksum => SchemaMigrationChecksumValidation::Valid,
        Ok(_) => SchemaMigrationChecksumValidation::Mismatch,
        Err(_) => SchemaMigrationChecksumValidation::UnknownVersion,
    }
}

/// The highest fence generation any journal event carries: the durable control
/// generation (a release bumps it, so after an applied migration it is the
/// generation the next fresh apply must expect). `0` for an empty journal.
fn durable_fence_generation(history: &MigrationHistory) -> u64 {
    history
        .events
        .iter()
        .map(|event| event.fence_generation)
        .max()
        .unwrap_or(0)
}

/// Every applied migration in ordinal order: id, ordinal, checksum.
fn applied_entries(history: &MigrationHistory) -> Vec<SchemaMigrationAppliedEntry> {
    history
        .applied
        .iter()
        .map(|event| SchemaMigrationAppliedEntry {
            id: event.migration.id.clone(),
            ordinal: event.migration.ordinal,
            checksum: event.checksum,
        })
        .collect()
}

/// Derive last-applied and in-flight fields from the durable history.
fn applied_fields(
    history: &MigrationHistory,
    has_fence_error: bool,
) -> (
    Option<String>,
    u64,
    Option<[u8; 32]>,
    Option<SchemaMigrationInFlight>,
) {
    let applied = history.applied.last();
    // Applied stays in the prefix even if the fence is still owned. Only
    // show it in flight if the journal tail hasn't reached FenceReleased
    // and status still sees a fence; release may win between the two reads.
    let pending = history.unresolved.last().or_else(|| {
        history
            .events
            .last()
            .filter(|event| has_fence_error && event.kind == JournalEventKind::Applied)
    });
    let in_flight = pending.map(|event| SchemaMigrationInFlight {
        migration_id: event.migration.id.clone(),
        ordinal: event.migration.ordinal,
        operation_index: event.operation_index,
        fence_generation: event.fence_generation,
        status: event_kind_str(event.kind).to_string(),
        // R1c step 2b-3b: surface the recorded evidence of an in-doubt or
        // failed unresolved event. Additive: present from the first numeric
        // form (O2) and skipped on the wire when `None`, exactly like the
        // legacy named projection.
        // The journal's free-form evidence string has no typed slot in the
        // numeric WireFault shape — surface it as an INTERNAL fault marker
        // (lossy; the durable evidence stays in the journal row).
        in_doubt_reason: (matches!(
            event.kind,
            JournalEventKind::InDoubt | JournalEventKind::Failed
        ) && event.evidence.is_some())
        .then_some(shamir_query_types::wire::WireFault {
            code: shamir_query_types::wire::WireFaultCode::Internal,
            repo: None,
            path: None,
            op_trace: None,
            row_index: None,
            column: None,
            iteration_index: None,
            grammar_member: None,
            numeric_limit: None,
            faults: None,
        }),
    });
    (
        applied.map(|event| event.migration.id.clone()),
        applied.map_or(0, |event| event.migration.ordinal),
        applied.map(|event| event.checksum),
        in_flight,
    )
}

fn event_kind_str(kind: JournalEventKind) -> &'static str {
    match kind {
        JournalEventKind::Started => "started",
        JournalEventKind::OperationIntent => "operation_intent",
        JournalEventKind::OperationComplete => "operation_complete",
        JournalEventKind::Applied => "applied",
        JournalEventKind::InDoubt => "in_doubt",
        JournalEventKind::Failed => "failed",
        JournalEventKind::RecoveryAcquired => "recovery_acquired",
        JournalEventKind::FenceReleased => "fence_released",
    }
}
