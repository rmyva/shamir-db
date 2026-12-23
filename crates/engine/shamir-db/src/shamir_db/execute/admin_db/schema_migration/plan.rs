//! Application-schema migration PLAN arm (release-1 R1c step 2b-2).
//!
//! Validates a client-submitted ordered migration set against the durable
//! applied prefix (design §3.3, §4.1, §4.4) and returns the typed plan for
//! the next migration — checksums recomputed server-side, order proven
//! against the journal, effects and their blast radius listed — with NO side
//! effect: no journal event, no fence, no schema changes. Function checks
//! use the same read-only admin dispatch as apply admission.
//!
//! Authorization is §5.2 `Manage` on the database, before any journal byte
//! is read. Refusals use the stable §5.3 codes only. Plan is primary-only;
//! prefix; apply (step 2b-3a) executes under the fence. Plan is primary-only;
//! the follower refusal sits in the server's single `BatchOp::ApplicationSchema`
//! gate (step 2b-1) plus the engine-side read-only flag (step 2b-3a).
//!
//! The admission helpers of this file (`authorize_database_manage`,
//! `map_store_error`, `applied_head`, `submission_body`, `coded`,
//! `refuse_hmac_gated`, `preflight_new_table_schemas`) are shared with
//! `apply.rs`. What the DDL handlers would refuse only during a run is refused
//! here and by apply alike (`apply/catalogue_preflight.rs`).

use shamir_collections::{TFxMap, TFxSet};
use shamir_query_types::admin::types::schema_migration::canonical::MigrationDictionaries;
use shamir_query_types::admin::types::schema_migration::{
    canonical_body_checksum_with, journaled_body_checksum_with, SchemaMigrationBody,
    SchemaMigrationError, SchemaMigrationOp, SchemaMigrationOperationKind,
    SchemaMigrationPlanRequest, SchemaMigrationPlanResult, SchemaMigrationPlannedOperation,
    SchemaMigrationPredecessor, SchemaMigrationRecoveryAdvice, SchemaMigrationSubmission,
    SchemaMigrationWarning,
};
use shamir_types::core::own_frame::on_heap;

use crate::access::{Action, Actor, ResourcePath};
use crate::query::admin::FieldRuleDto;
use crate::query::batch::{BatchError, BatchOp};
use crate::query::read::{QueryRecord, QueryResult};
use crate::shamir_db::system_store::{DatabaseIdentity, MigrationHistory};

use super::super::admin_dispatch::ShamirAdminExecutor;
use super::apply::{carried_operations, preflight_catalogue};
use super::dictionaries::{live_dictionaries, submissions_repos};
use super::function_family::admission::{
    authorize_superuser_operations, family_batch_op, is_function_family, preflight_checks,
    preflight_dependencies, validate_binding_scope,
};

/// §5.2 authorization for the plan arm: `Manage` on the database through the
/// normal `authorize_access` path — no bypass — before any journal byte is
/// read. A caller with only `Read` is refused.
pub(in crate::shamir_db::execute) async fn authorize_database_manage(
    executor: &ShamirAdminExecutor,
) -> Result<(), BatchError> {
    executor
        .shamir
        .authorize_access(
            &executor.actor,
            &ResourcePath::database(executor.db_name.clone()),
            Action::Manage,
        )
        .await
        .map_err(|error| BatchError::QueryError {
            alias: String::new(),
            message: error.to_string(),
            code: Some("access_denied".to_string()),
        })
}

/// What a table name means at one point of a migration body.
#[derive(Clone, Copy)]
enum Binding<'a> {
    /// The table that bears this name now.
    Current(&'a str),
    /// A table the body creates.
    Created,
    /// Renamed away by the body.
    Gone,
}

fn binding<'a>(
    bound: &TFxMap<(&'a str, &'a str), Binding<'a>>,
    repo: &'a str,
    name: &'a str,
) -> Binding<'a> {
    let key = (repo, name);
    bound.get(&key).copied().unwrap_or(Binding::Current(name))
}

/// Schema rules need `Manage` on their table, and a foreign key on the table it
/// references, as outside a migration, before anything is journaled. Names are
/// followed through the body's creates and renames, so the check lands on the
/// table that will bear the name; a table the body creates is its author's. An
/// absent table is refused like a closed one. `operations` are those still to
/// run.
pub(in crate::shamir_db::execute) async fn authorize_schema_rule_operations(
    executor: &ShamirAdminExecutor,
    operations: &[SchemaMigrationOp],
) -> Result<(), BatchError> {
    if matches!(executor.actor, Actor::System | Actor::Admin(_)) {
        return Ok(());
    }
    let db = executor.db_name.as_str();
    let exists = |repo: &str, table: &str| {
        executor.shamir.catalogue_table_exists(db, repo, table) == Some(true)
    };
    let mut bound: TFxMap<(&str, &str), Binding<'_>> = TFxMap::default();
    for operation in operations {
        let (repo, table, rules): (&str, &str, &[FieldRuleDto]) = match operation {
            SchemaMigrationOp::CreateTable(op) => {
                let (repo, name) = (op.repo.as_str(), op.create_table.as_str());
                // `if_not_exists` on a present table creates nothing.
                if !matches!(binding(&bound, repo, name), Binding::Current(t) if exists(repo, t)) {
                    bound.insert((repo, name), Binding::Created);
                }
                continue;
            }
            SchemaMigrationOp::RenameTable(op) => {
                let (repo, from) = (op.repo.as_str(), op.rename_table.as_str());
                let moved = binding(&bound, repo, from);
                // An absent source was renamed by an interrupted run: `to`
                // already bears the table.
                if !matches!(moved, Binding::Current(t) if !exists(repo, t)) {
                    bound.insert((repo, op.to.as_str()), moved);
                    bound.insert((repo, from), Binding::Gone);
                }
                continue;
            }
            SchemaMigrationOp::SetTableSchema(op) => (&op.repo, &op.set_table_schema, &op.schema),
            SchemaMigrationOp::AddSchemaRule(op) => (
                &op.repo,
                &op.add_schema_rule,
                std::slice::from_ref(&op.rule),
            ),
            SchemaMigrationOp::RemoveSchemaRule(op) => (&op.repo, &op.remove_schema_rule, &[]),
            _ => continue,
        };
        let parents = rules
            .iter()
            .filter_map(|rule| rule.constraints.foreign_key.as_ref())
            .map(|fk| fk.ref_table.as_str());
        for name in std::iter::once(table).chain(parents) {
            let current = match binding(&bound, repo, name) {
                Binding::Current(current) => current,
                Binding::Created => continue,
                Binding::Gone => {
                    return Err(coded(
                        "access_denied",
                        format!("no right to manage table '{repo}/{name}'"),
                    ))
                }
            };
            let path = ResourcePath::table(db, repo, current);
            executor
                .shamir
                .authorize_access(&executor.actor, &path, Action::Manage)
                .await
                .map_err(|error| coded("access_denied", error.to_string()))?;
        }
    }
    Ok(())
}

/// Refuse rules of a new table that could not be stored before anything is
/// journaled: a failure after an intent leaves the database fenced.
pub(in crate::shamir_db::execute) async fn preflight_new_table_schemas(
    executor: &ShamirAdminExecutor,
    operations: &[SchemaMigrationOp],
) -> Result<(), BatchError> {
    for operation in operations {
        let SchemaMigrationOp::CreateTable(op) = operation else {
            continue;
        };
        let Some(rules) = op.schema.as_deref().filter(|rules| !rules.is_empty()) else {
            continue;
        };
        // A missing repository has its own refusal.
        let db = executor.shamir.get_db(&executor.db_name);
        if db.and_then(|db| db.get_repo(&op.repo)).is_none() {
            continue;
        }
        executor
            .check_new_table_schema(&op.repo, &op.create_table, rules)
            .await?;
    }
    Ok(())
}

/// Refuse an HMAC-gated operation: a migration body cannot carry verifiable
/// session tags, so no run could ever execute it.
pub(in crate::shamir_db::execute) fn refuse_hmac_gated(
    operations: &[SchemaMigrationOp],
    migration_id: &str,
) -> Result<(), BatchError> {
    for operation in operations {
        let Some(op) = fence_batch_op(operation) else {
            continue;
        };
        if shamir_query_types::hmac::hmac_policy(&op)
            == shamir_query_types::hmac::HmacPolicy::Required
        {
            return Err(coded(
                "hmac_required",
                format!(
                    "operation '{}' of migration {migration_id} is HMAC-gated; migration \
                     bodies cannot carry verifiable session-HMAC tags in this step, so the \
                     migration is stopped before any intent is written",
                    operation_kind_name(operation_kind_and_target(operation).0)
                ),
            ));
        }
    }
    Ok(())
}

/// Convert an admitted migration operation to its `BatchOp` shape for the
/// HMAC-policy preflight, delegating function and validator shapes.
fn fence_batch_op(operation: &SchemaMigrationOp) -> Option<BatchOp> {
    match operation {
        SchemaMigrationOp::CreateTable(op) => Some(BatchOp::CreateTable((**op).clone())),
        SchemaMigrationOp::DropTable(op) => Some(BatchOp::DropTable((**op).clone())),
        SchemaMigrationOp::RenameTable(op) => Some(BatchOp::RenameTable((**op).clone())),
        SchemaMigrationOp::CreateIndex(op) => Some(BatchOp::CreateIndex((**op).clone())),
        SchemaMigrationOp::DropIndex(op) => Some(BatchOp::DropIndex((**op).clone())),
        SchemaMigrationOp::RenameIndex(op) => Some(BatchOp::RenameIndex((**op).clone())),
        SchemaMigrationOp::SetTableSchema(op) => Some(BatchOp::SetTableSchema((**op).clone())),
        SchemaMigrationOp::AddSchemaRule(op) => Some(BatchOp::AddSchemaRule((**op).clone())),
        SchemaMigrationOp::RemoveSchemaRule(op) => Some(BatchOp::RemoveSchemaRule((**op).clone())),
        _ => family_batch_op(operation),
    }
}

/// Validate the submitted set against the durable journal and encode the
/// typed plan for the NEXT migration as the admin record. Writes nothing.
pub(in crate::shamir_db::execute) async fn plan_application_schema(
    executor: &ShamirAdminExecutor,
    request: &SchemaMigrationPlanRequest,
) -> Result<QueryResult, BatchError> {
    let store = executor.shamir.system_store();
    let serving = store
        .schema_migration_identity(&executor.db_name)
        .await
        .map_err(map_store_error)?;
    let target = DatabaseIdentity(request.target.database_identity);
    if target != serving {
        return Err(coded(
            "schema_migration_identity_mismatch",
            format!(
                "plan targets database identity {target} but the serving database is {serving}"
            ),
        ));
    }
    let history = store
        .read_schema_migration_history(serving)
        .await
        .map_err(map_store_error)?;
    // ONE shared classification with STATUS and APPLY (brief 87, item 4),
    // using migration-only admission semantics so a foreign Lifecycle slot
    // reports in progress; ordinary write/batch observers remain unchanged.
    // Unresolved history (including a journal-only Started tail) and an Applied
    // tail without FenceReleased are in doubt.
    let fence_code = executor
        .shamir
        .schema_migration_admission_state_code(serving, &history);
    if let Some(code) = fence_code {
        // The unresolved metadata is optional: it names the interrupted
        // migration when there is one; an `Applied` tail has none.
        let reason = match history.unresolved.last() {
            Some(event) => format!(
                "migration {} (ordinal {}) is unresolved; no plan is issued",
                event.migration.id, event.migration.ordinal
            ),
            None => format!(
                "database '{}' still holds a migration fence; no plan is issued",
                executor.db_name
            ),
        };
        return Err(coded(code, reason));
    }
    let head = applied_head(&history);
    let predecessor = SchemaMigrationPredecessor {
        migration_id: head.map(|(id, _, _)| id.to_string()),
        ordinal: head.map_or(0, |(_, ordinal, _)| ordinal),
        checksum: head.map_or([0; 32], |(_, _, checksum)| checksum),
    };
    if request.expected_predecessor != predecessor {
        return Err(coded(
            "schema_migration_predecessor_mismatch",
            format!(
                "expected predecessor {}/{}/{:?} does not match the journal head",
                predecessor.migration_id.as_deref().unwrap_or("-"),
                predecessor.ordinal,
                predecessor.checksum
            ),
        ));
    }
    // One pin set over every submitted body's repos: each operation
    // resolves through its own repo's LIVE dictionary (field-id wire §11).
    let repos = submissions_repos(&request.migrations);
    let dictionaries = live_dictionaries(&executor.shamir, &executor.db_name, &repos).await;
    let next = validate_submissions(&history, request, predecessor.ordinal, &dictionaries)?;
    // Only the planned migration counts; the applied prefix is not re-run.
    on_heap(|| authorize_superuser_operations(executor, &next.operations)).await?;
    for operation in &next.operations {
        validate_binding_scope(&executor.db_name, operation)?;
    }
    refuse_hmac_gated(&next.operations, &next.metadata.id)?;
    // What a refused run of this ordinal already applied is not judged again.
    let carried =
        on_heap(|| carried_operations(executor, &history, next.metadata.ordinal, &next.operations))
            .await?
            .len();
    let pending = &next.operations[carried..];
    on_heap(|| authorize_schema_rule_operations(executor, pending)).await?;
    on_heap(|| preflight_new_table_schemas(executor, pending)).await?;
    on_heap(|| preflight_checks(executor, &next.operations)).await?;
    on_heap(|| preflight_catalogue(executor, pending)).await?;
    let dependencies_resolved =
        on_heap(|| preflight_dependencies(executor, &next.function_dependencies, false)).await?;
    let result = plan_result(
        request.protocol_version,
        &predecessor,
        next,
        dependencies_resolved,
    );
    Ok(QueryResult {
        records: vec![QueryRecord::TypedReply(Box::new(
            shamir_query_types::read::TypedReplyDto::SchemaMigrationPlanResult(result),
        ))],
        ..QueryResult::default()
    })
}

/// Server-side validation of every submitted migration: nothing is trusted
/// from the client. Per body — typed admission (`validate`), server-recomputed
/// canonical checksum, and the exact continuation of the applied prefix with
/// no gap, duplicate, or reorder. A submission for an already-applied ordinal
/// must carry the identical id/ordinal/checksum; a changed body is refused
/// without any write. Returns the FIRST unapplied submission to plan.
fn validate_submissions<'a>(
    history: &MigrationHistory,
    request: &'a SchemaMigrationPlanRequest,
    last_applied_ordinal: u64,
    dictionaries: &MigrationDictionaries,
) -> Result<&'a SchemaMigrationSubmission, BatchError> {
    let mut expected_ordinal = last_applied_ordinal.checked_add(1).ok_or_else(|| {
        coded(
            "schema_migration_gap",
            "applied ordinal prefix is exhausted".to_string(),
        )
    })?;
    let mut seen_ids: TFxSet<&str> = TFxSet::with_hasher(shamir_collections::THasher::default());
    let mut planned: Option<&'a SchemaMigrationSubmission> = None;
    for submission in &request.migrations {
        let body = submission_body(submission);
        body.validate().map_err(admission_refusal)?;
        let applied = history
            .applied
            .iter()
            .find(|event| event.migration.ordinal == submission.metadata.ordinal);
        // Applied history may predate the current canonical form.
        let recomputed = match applied {
            Some(_) => journaled_body_checksum_with(&body, dictionaries),
            None => canonical_body_checksum_with(&body, dictionaries),
        }
        .map_err(|error| BatchError::QueryError {
            alias: String::new(),
            message: error.to_string(),
            code: None,
        })?;
        if recomputed != submission.checksum {
            return Err(coded(
                "schema_migration_checksum_mismatch",
                format!(
                    "submitted checksum does not match the canonical body of migration {}",
                    submission.metadata.id
                ),
            ));
        }
        if !seen_ids.insert(submission.metadata.id.as_str()) {
            return Err(coded(
                "schema_migration_gap",
                format!("duplicate migration id {}", submission.metadata.id),
            ));
        }
        if let Some(applied) = applied {
            if applied.migration.id != submission.metadata.id || applied.checksum != recomputed {
                return Err(coded(
                    "schema_migration_checksum_mismatch",
                    format!(
                        "migration {} redefines applied ordinal {} with a different body",
                        submission.metadata.id, submission.metadata.ordinal
                    ),
                ));
            }
            continue; // already applied verbatim — not part of the plan
        }
        if submission.metadata.ordinal != expected_ordinal {
            return Err(coded(
                "schema_migration_gap",
                format!(
                    "migration {} has ordinal {} but the journal continues at {expected_ordinal}",
                    submission.metadata.id, submission.metadata.ordinal
                ),
            ));
        }
        expected_ordinal += 1;
        if planned.is_none() {
            planned = Some(submission);
        }
    }
    planned.ok_or_else(|| {
        coded(
            "schema_migration_gap",
            "the submitted set contains no unapplied migration to plan".to_string(),
        )
    })
}

/// The applied-prefix head: last applied migration (id, ordinal, checksum).
pub(in crate::shamir_db::execute) fn applied_head(
    history: &MigrationHistory,
) -> Option<(&str, u64, [u8; 32])> {
    history.applied.last().map(|event| {
        (
            event.migration.id.as_str(),
            event.migration.ordinal,
            event.checksum,
        )
    })
}

/// Rebuild the typed body view of a submission for checksum recomputation.
pub(in crate::shamir_db::execute) fn submission_body(
    submission: &SchemaMigrationSubmission,
) -> SchemaMigrationBody {
    SchemaMigrationBody {
        metadata: submission.metadata.clone(),
        function_dependencies: submission.function_dependencies.clone(),
        operations: submission.operations.clone(),
    }
}

/// Assemble the typed plan for the next migration: per-operation effect
/// entries with stable kind and target, warnings set by rule (§4.3, §4.4),
/// and the server-wide fence flag for server-global registrations.
fn plan_result(
    protocol_version: u16,
    predecessor: &SchemaMigrationPredecessor,
    submission: &SchemaMigrationSubmission,
    dependencies_resolved: bool,
) -> SchemaMigrationPlanResult {
    let mut operations = Vec::with_capacity(submission.operations.len());
    let server_global = submission.operations.iter().any(is_function_family);
    for (index, operation) in submission.operations.iter().enumerate() {
        let (kind, target) = operation_kind_and_target(operation);
        let mut function_registration: Option<String> = None;
        let mut validator_registration: Option<String> = None;
        match operation {
            SchemaMigrationOp::CreateFunction(op) => {
                function_registration = Some(op.create_function.clone());
            }
            SchemaMigrationOp::DropFunction(op) => {
                function_registration = Some(op.drop_function.clone());
            }
            SchemaMigrationOp::RenameFunction(op) => {
                function_registration = Some(op.rename_function.clone());
            }
            SchemaMigrationOp::AlterFunction(op) => {
                function_registration = Some(op.alter_function.clone());
            }
            // Read-only: it registers nothing and has no target name.
            SchemaMigrationOp::CheckFunction(_) => {}
            SchemaMigrationOp::CreateValidator(op) => {
                validator_registration = Some(op.create_validator.clone());
            }
            SchemaMigrationOp::DropValidator(op) => {
                validator_registration = Some(op.drop_validator.clone());
            }
            SchemaMigrationOp::RenameValidator(op) => {
                validator_registration = Some(op.rename_validator.clone());
            }
            SchemaMigrationOp::BindValidator(op) => {
                validator_registration = Some(op.bind_validator.clone());
            }
            SchemaMigrationOp::UnbindValidator(op) => {
                validator_registration = Some(op.unbind_validator.clone());
            }
            _ => {}
        }
        let dependent_functions = if function_registration.is_some() {
            submission
                .function_dependencies
                .iter()
                .map(|dependency| dependency.function.clone())
                .collect()
        } else {
            Vec::new()
        };
        let affected_database_registrations: Vec<String> = function_registration
            .into_iter()
            .chain(validator_registration)
            .collect();
        operations.push(SchemaMigrationPlannedOperation {
            operation_index: u32::try_from(index).unwrap_or(u32::MAX),
            operation_kind: kind,
            target: target.to_string(),
            work_bound: None,
            dependent_functions,
            affected_database_registrations,
        });
    }
    let mut warnings = vec![SchemaMigrationWarning::MaintenanceFenceRequired];
    if server_global {
        warnings.push(SchemaMigrationWarning::ServerGlobalRegistrationBlastRadius);
        warnings.push(SchemaMigrationWarning::DependencyListMustBeReviewed);
    }
    let mut recovery_summary = vec![
        SchemaMigrationRecoveryAdvice::ResumeUnderNewFence,
        SchemaMigrationRecoveryAdvice::Reconcile,
        SchemaMigrationRecoveryAdvice::Restore,
    ];
    if !dependencies_resolved {
        recovery_summary.push(SchemaMigrationRecoveryAdvice::UnresolvedDependencies);
    }
    if !submission.function_dependencies.is_empty() {
        recovery_summary.push(SchemaMigrationRecoveryAdvice::ReviewDeclaredDependencies);
    }
    SchemaMigrationPlanResult {
        protocol_version,
        migration: submission.metadata.clone(),
        checksum: submission.checksum,
        predecessor: predecessor.clone(),
        operations,
        total_work_bound: None,
        warnings,
        recovery_summary: Some(recovery_summary),
        requires_server_wide_fence: Some(
            server_global || !submission.function_dependencies.is_empty(),
        ),
    }
}

/// Stable snake_case kind and target object of one admitted operation.
pub(in crate::shamir_db::execute) fn operation_kind_and_target(
    operation: &SchemaMigrationOp,
) -> (SchemaMigrationOperationKind, &str) {
    match operation {
        SchemaMigrationOp::CreateTable(op) => {
            (SchemaMigrationOperationKind::CreateTable, &op.create_table)
        }
        SchemaMigrationOp::DropTable(op) => {
            (SchemaMigrationOperationKind::DropTable, &op.drop_table)
        }
        SchemaMigrationOp::RenameTable(op) => {
            (SchemaMigrationOperationKind::RenameTable, &op.rename_table)
        }
        SchemaMigrationOp::CreateIndex(op) => {
            (SchemaMigrationOperationKind::CreateIndex, &op.create_index)
        }
        SchemaMigrationOp::DropIndex(op) => {
            (SchemaMigrationOperationKind::DropIndex, &op.drop_index)
        }
        SchemaMigrationOp::RenameIndex(op) => {
            (SchemaMigrationOperationKind::RenameIndex, &op.rename_index)
        }
        SchemaMigrationOp::SetTableSchema(op) => (
            SchemaMigrationOperationKind::SetTableSchema,
            &op.set_table_schema,
        ),
        SchemaMigrationOp::AddSchemaRule(op) => (
            SchemaMigrationOperationKind::AddSchemaRule,
            &op.add_schema_rule,
        ),
        SchemaMigrationOp::RemoveSchemaRule(op) => (
            SchemaMigrationOperationKind::RemoveSchemaRule,
            &op.remove_schema_rule,
        ),
        SchemaMigrationOp::CreateFunction(op) => (
            SchemaMigrationOperationKind::CreateFunction,
            &op.create_function,
        ),
        SchemaMigrationOp::DropFunction(op) => (
            SchemaMigrationOperationKind::DropFunction,
            &op.drop_function,
        ),
        SchemaMigrationOp::RenameFunction(op) => (
            SchemaMigrationOperationKind::RenameFunction,
            &op.rename_function,
        ),
        SchemaMigrationOp::CheckFunction(_) => (SchemaMigrationOperationKind::CheckFunction, ""),
        SchemaMigrationOp::AlterFunction(op) => (
            SchemaMigrationOperationKind::AlterFunction,
            &op.alter_function,
        ),
        SchemaMigrationOp::CreateValidator(op) => (
            SchemaMigrationOperationKind::CreateValidator,
            &op.create_validator,
        ),
        SchemaMigrationOp::DropValidator(op) => (
            SchemaMigrationOperationKind::DropValidator,
            &op.drop_validator,
        ),
        SchemaMigrationOp::RenameValidator(op) => (
            SchemaMigrationOperationKind::RenameValidator,
            &op.rename_validator,
        ),
        SchemaMigrationOp::BindValidator(op) => (
            SchemaMigrationOperationKind::BindValidator,
            &op.bind_validator,
        ),
        SchemaMigrationOp::UnbindValidator(op) => (
            SchemaMigrationOperationKind::UnbindValidator,
            &op.unbind_validator,
        ),
    }
}

/// Stable snake_case name of one [`SchemaMigrationOperationKind`], used for
/// the human-readable HMAC admission error text in `apply.rs`.
pub(in crate::shamir_db::execute) fn operation_kind_name(
    kind: SchemaMigrationOperationKind,
) -> &'static str {
    match kind {
        SchemaMigrationOperationKind::CreateTable => "create_table",
        SchemaMigrationOperationKind::DropTable => "drop_table",
        SchemaMigrationOperationKind::RenameTable => "rename_table",
        SchemaMigrationOperationKind::CreateIndex => "create_index",
        SchemaMigrationOperationKind::DropIndex => "drop_index",
        SchemaMigrationOperationKind::RenameIndex => "rename_index",
        SchemaMigrationOperationKind::SetTableSchema => "set_table_schema",
        SchemaMigrationOperationKind::AddSchemaRule => "add_schema_rule",
        SchemaMigrationOperationKind::RemoveSchemaRule => "remove_schema_rule",
        SchemaMigrationOperationKind::CreateFunction => "create_function",
        SchemaMigrationOperationKind::DropFunction => "drop_function",
        SchemaMigrationOperationKind::RenameFunction => "rename_function",
        SchemaMigrationOperationKind::CheckFunction => "check_function",
        SchemaMigrationOperationKind::AlterFunction => "alter_function",
        SchemaMigrationOperationKind::CreateValidator => "create_validator",
        SchemaMigrationOperationKind::DropValidator => "drop_validator",
        SchemaMigrationOperationKind::RenameValidator => "rename_validator",
        SchemaMigrationOperationKind::BindValidator => "bind_validator",
        SchemaMigrationOperationKind::UnbindValidator => "unbind_validator",
    }
}

pub(in crate::shamir_db::execute) fn coded(code: &str, message: String) -> BatchError {
    BatchError::QueryError {
        alias: String::new(),
        message,
        code: Some(code.to_string()),
    }
}

/// A refused migration body; only the nesting bound has a code of its own.
pub(in crate::shamir_db::execute) fn admission_refusal(error: SchemaMigrationError) -> BatchError {
    let code = match &error {
        SchemaMigrationError::NestingTooDeep { .. } => Some("nesting_too_deep".to_string()),
        _ => None,
    };
    BatchError::QueryError {
        alias: String::new(),
        message: error.to_string(),
        code,
    }
}

/// §5.3 mapping — the same convention as the status arm's `map_store_error`:
/// journal corruption / durability failures are
/// `schema_migration_durability_unavailable`; a missing database keeps the
/// engine's existing `not_found`.
pub(in crate::shamir_db::execute) fn map_store_error(error: crate::DbError) -> BatchError {
    let code = match &error {
        crate::DbError::NotFound(_) => "not_found",
        _ => "schema_migration_durability_unavailable",
    };
    BatchError::QueryError {
        alias: String::new(),
        message: error.to_string(),
        code: Some(code.to_string()),
    }
}
