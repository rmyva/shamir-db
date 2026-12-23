//! How a run that does not finish ends: released when the refused step is
//! proven to have changed nothing, fenced otherwise.

use shamir_query_types::admin::types::schema_migration::SchemaMigrationOp;
use shamir_types::core::own_frame::on_heap;

use crate::query::batch::BatchError;
use crate::shamir_db::system_store::{carried_intent, JournalEventKind, SchemaMigrationStep};

use super::super::super::super::admin_dispatch::ShamirAdminExecutor;
use super::super::super::function_family::admission;
use super::super::apply_journal::{append_step, durability_error, record_in_doubt, JournalRef};
use super::refusal::{self, StepState};
use super::verify::verify_postcondition;

/// How a run that did not finish ends.
pub(in super::super) enum Stop {
    /// A refused step changed nothing: the journal ended the run and released
    /// the fence.
    Released(BatchError),
    /// The run stays fenced, to be resumed.
    Fenced(BatchError),
}

impl From<BatchError> for Stop {
    fn from(error: BatchError) -> Self {
        Self::Fenced(error)
    }
}

pub(in super::super) fn access_denied(error: &BatchError) -> bool {
    matches!(error, BatchError::QueryError { code: Some(code), .. } if code == "access_denied")
}

pub(in super::super) fn preserve_family_denial(
    operation: &SchemaMigrationOp,
    error: BatchError,
    fallback: BatchError,
) -> BatchError {
    if admission::is_function_family(operation) && access_denied(&error) {
        error
    } else {
        fallback
    }
}

/// A step that ran and failed with `error`. It ends the run cleanly when
/// `operation` is proven unchanged since `before`, else leaves it in doubt.
pub(in super::super) async fn refused_or_in_doubt(
    executor: &ShamirAdminExecutor,
    journal: &JournalRef<'_>,
    operation: &SchemaMigrationOp,
    step: (u32, usize),
    (before, what): (Option<&StepState>, &str),
    error: BatchError,
) -> Stop {
    if on_heap(|| refusal::unchanged(executor, operation, before, &error)).await {
        let ended = on_heap(|| refusal::end_run(executor, journal, operation, step, &error)).await;
        if let Some(answer) = ended {
            return Stop::Released(answer);
        }
    }
    let (index, _) = step;
    let evidence = format!("operation {index} {what}: {error}");
    let in_doubt = on_heap(|| record_in_doubt(executor, journal, index, evidence)).await;
    Stop::Fenced(preserve_family_denial(operation, error, in_doubt))
}

/// A step refused before anything of it ran.
pub(in super::super) async fn refused_before_running(
    executor: &ShamirAdminExecutor,
    journal: &JournalRef<'_>,
    operation: &SchemaMigrationOp,
    step: (u32, usize),
    error: BatchError,
) -> Stop {
    if refusal::outcome_known(&error) {
        let ended = on_heap(|| refusal::end_run(executor, journal, operation, step, &error)).await;
        if let Some(answer) = ended {
            return Stop::Released(answer);
        }
    }
    Stop::Fenced(error)
}

/// An operation a refused run already applied: check it still holds, then
/// journal it with that run's pre-state, without running it. `later` are the
/// carried operations after it. `announce` is the carried count the intent
/// records, or `None` when the intent is already journaled.
pub(in super::super) async fn carry_operation(
    executor: &ShamirAdminExecutor,
    db: &str,
    journal: &JournalRef<'_>,
    operation: &SchemaMigrationOp,
    step: (u32, usize),
    (recorded, later, announce): (Option<&str>, &[SchemaMigrationOp], Option<usize>),
) -> Result<(Option<String>, String), Stop> {
    let held =
        on_heap(|| verify_postcondition(executor, db, operation, true, recorded, later)).await;
    let evidence = match held {
        Ok(evidence) => evidence,
        Err(error) => {
            return Err(on_heap(|| {
                refused_before_running(executor, journal, operation, step, error)
            })
            .await);
        }
    };
    let (index, _) = step;
    let intent = recorded.map(str::to_owned);
    let announced = announce.map(|count| {
        (
            JournalEventKind::OperationIntent,
            Some(carried_intent(count, recorded)),
        )
    });
    let completed = (JournalEventKind::OperationComplete, Some(evidence.clone()));
    for (kind, record) in announced.into_iter().chain([completed]) {
        let event = SchemaMigrationStep {
            kind,
            operation_index: Some(index),
            evidence: record,
        };
        on_heap(|| append_step(executor, journal, event))
            .await
            .map_err(|error| durability_error(error, true))?;
    }
    Ok((intent, evidence))
}
