//! The end of a run at a refused operation. Refused and proven to have changed
//! nothing, a step leaves no uncertainty: the journal records the refusal, the
//! fence is released and the earlier steps stay as they are. Without the proof
//! the run stays in doubt.
//!
//! Proof: everything the operation may write reads as it did before it ran.
//!
//! | operation | read before and after |
//! |---|---|
//! | create table | the table, live and its catalogue row |
//! | create index | the table's row, the index in every family |
//! | rename table | both names live, their rows, the rename fence |
//! | rename index | the table's row, both index names |
//! | set, add, remove rules | the table's row |
//! | function and validator operations | the registration fingerprints of the intent |
//! | check function | nothing, it writes nothing |
//! | drop table or index | no proof: a cascade removes piece by piece |
//!
//! A failure that leaves a write in doubt (an unknown WAL outcome, the journal
//! or catalogue unavailable) is never a refusal.

use shamir_query_types::admin::types::schema_migration::SchemaMigrationOp;
use shamir_types::core::own_frame::on_heap;

use crate::query::batch::BatchError;
use crate::types::value::QueryValue;

use super::super::super::super::admin_dispatch::ShamirAdminExecutor;
use super::super::super::function_family::{admission, reconcile};
use super::super::super::plan::{
    coded, map_store_error, operation_kind_and_target, operation_kind_name,
};
use super::super::apply_journal::JournalRef;
use super::ddl_postconditions::{index_exists, table_exists};

/// What one operation may write, as stored right now.
#[derive(Default, PartialEq)]
pub(in super::super) struct StepState {
    present: Vec<bool>,
    rows: Vec<Option<QueryValue>>,
    registration: Option<String>,
}

/// `None`: no proof can be made of this operation.
pub(in super::super) async fn capture(
    executor: &ShamirAdminExecutor,
    operation: &SchemaMigrationOp,
) -> Result<Option<StepState>, BatchError> {
    let mut state = StepState::default();
    match operation {
        SchemaMigrationOp::CreateTable(op) => {
            table(executor, &op.repo, &op.create_table, &mut state).await?;
        }
        SchemaMigrationOp::CreateIndex(op) => {
            table(executor, &op.repo, &op.table, &mut state).await?;
            index(executor, &op.repo, &op.table, &op.create_index, &mut state).await?;
        }
        SchemaMigrationOp::RenameTable(op) => {
            table(executor, &op.repo, &op.rename_table, &mut state).await?;
            table(executor, &op.repo, &op.to, &mut state).await?;
            let repo = executor.live_repo(&op.repo);
            state.present.push(repo.is_some_and(|repo| {
                repo.check_table_rename_fence(&op.rename_table).is_ok()
                    && repo.check_table_rename_fence(&op.to).is_ok()
            }));
        }
        SchemaMigrationOp::RenameIndex(op) => {
            table(executor, &op.repo, &op.table, &mut state).await?;
            index(executor, &op.repo, &op.table, &op.rename_index, &mut state).await?;
            index(executor, &op.repo, &op.table, &op.to, &mut state).await?;
        }
        SchemaMigrationOp::SetTableSchema(op) => {
            table(executor, &op.repo, &op.set_table_schema, &mut state).await?;
        }
        SchemaMigrationOp::AddSchemaRule(op) => {
            table(executor, &op.repo, &op.add_schema_rule, &mut state).await?;
        }
        SchemaMigrationOp::RemoveSchemaRule(op) => {
            table(executor, &op.repo, &op.remove_schema_rule, &mut state).await?;
        }
        SchemaMigrationOp::CheckFunction(_) => {}
        SchemaMigrationOp::DropTable(_) | SchemaMigrationOp::DropIndex(_) => return Ok(None),
        _ => {
            debug_assert!(admission::is_function_family(operation));
            state.registration =
                Some(on_heap(|| reconcile::capture_intent(executor, operation)).await?);
        }
    }
    Ok(Some(state))
}

async fn table(
    executor: &ShamirAdminExecutor,
    repo: &str,
    name: &str,
    state: &mut StepState,
) -> Result<(), BatchError> {
    let db = executor.db_name.as_str();
    state
        .present
        .push(table_exists(&executor.shamir, db, repo, name));
    let row = executor
        .shamir
        .system_store()
        .load_table_record(db, repo, name)
        .await
        .map_err(map_store_error)?;
    state.rows.push(row);
    Ok(())
}

async fn index(
    executor: &ShamirAdminExecutor,
    repo: &str,
    table: &str,
    name: &str,
    state: &mut StepState,
) -> Result<(), BatchError> {
    let present = on_heap(|| index_exists(executor, repo, table, name)).await?;
    state.present.push(present);
    Ok(())
}

/// Whether `error` leaves nothing in doubt about what was written.
pub(in super::super) fn outcome_known(error: &BatchError) -> bool {
    !matches!(error, BatchError::WalOutcomeUnknown { .. })
        && !matches!(
            error.code(),
            Some(
                "wal_outcome_unknown"
                    | "wal_requires_reopen"
                    | "repo_requires_reopen"
                    | "reopen_required"
                    | "wal_durability"
                    | "schema_migration_durability_unavailable"
            )
        )
}

/// Whether `operation`, failed with `error`, is proven to have changed
/// nothing since `before`.
pub(in super::super) async fn unchanged(
    executor: &ShamirAdminExecutor,
    operation: &SchemaMigrationOp,
    before: Option<&StepState>,
    error: &BatchError,
) -> bool {
    let Some(before) = before.filter(|_| outcome_known(error)) else {
        return false;
    };
    matches!(
        on_heap(|| capture(executor, operation)).await,
        Ok(Some(after)) if after == *before
    )
}

/// Journal that the run ends at operation `index`, refused with `cause` and
/// having changed nothing, and release the fence. Returns what to answer, or
/// `None` when the journal could not be written and the run stays fenced.
pub(in super::super) async fn end_run(
    executor: &ShamirAdminExecutor,
    journal: &JournalRef<'_>,
    operation: &SchemaMigrationOp,
    (index, operations): (u32, usize),
    cause: &BatchError,
) -> Option<BatchError> {
    let (kind, target) = operation_kind_and_target(operation);
    let step = format!(
        "operation {index} of {operations}, {} '{target}'",
        operation_kind_name(kind)
    );
    let evidence = format!("{step} was refused and changed nothing: {cause}");
    let store = executor.shamir.system_store();
    let released = on_heap(|| {
        store.refuse_schema_migration_step(
            (journal.serving, journal.generation),
            journal.metadata.clone(),
            journal.checksum,
            (index, evidence.clone()),
            journal.context,
        )
    })
    .await;
    if let Err(error) = released {
        log::warn!(
            "schema migration '{}': recording the refusal of {step} failed: {error}",
            journal.metadata.id
        );
        return None;
    }
    // The run's own codes would ask for a reconcile nothing needs.
    let code = cause
        .code()
        .filter(|code| {
            !code.starts_with("schema_migration_") || *code == "schema_migration_operation_deferred"
        })
        .unwrap_or("validation");
    Some(coded(
        code,
        format!(
            "migration '{}' (ordinal {}) stopped: {evidence}. The operations before it are \
             applied and stay; the database accepts writes. Apply a corrected body for this \
             ordinal, keeping the applied operations unchanged at its start.",
            journal.metadata.id, journal.metadata.ordinal
        ),
    ))
}
