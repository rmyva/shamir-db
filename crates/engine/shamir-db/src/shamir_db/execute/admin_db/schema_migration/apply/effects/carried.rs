//! What a refused run already did of the body now submitted for its ordinal.

use shamir_query_types::admin::types::schema_migration::SchemaMigrationOp;
use shamir_types::core::own_frame::on_heap;

use crate::query::batch::BatchError;
use crate::shamir_db::system_store::{split_carried, JournalEventKind, MigrationHistory};

use super::super::super::super::admin_dispatch::ShamirAdminExecutor;
#[cfg(test)]
use super::super::super::plan::coded;
use super::verify::verify_postcondition;

#[cfg(test)]
tokio::task_local! {
    /// Test seam: the checks of carried operations fail to read.
    pub(in crate::shamir_db) static CARRY_READ_FAULT: ();
}

/// The pre-states of the leading `operations` of migration `ordinal` that a
/// refused run completed: equal to that run's and still in effect. A new run
/// records them without running them, and the preflight does not judge them.
/// An unfinished run that journaled how many it carries is taken at its word.
/// Only a failed postcondition says an effect is gone; any other error of a
/// check is returned.
pub(in crate::shamir_db::execute::admin_db_schema_migration) async fn carried_operations<'a>(
    executor: &ShamirAdminExecutor,
    history: &'a MigrationHistory,
    ordinal: u64,
    operations: &[SchemaMigrationOp],
) -> Result<&'a [Option<String>], BatchError> {
    let Some(run) = history
        .refused
        .as_ref()
        .filter(|run| run.ordinal == ordinal && !run.named)
    else {
        return Ok(&[]);
    };
    let mut carried = operations
        .iter()
        .zip(&run.body.operations)
        .take(run.completed.len())
        .take_while(|(submitted, ran)| submitted == ran)
        .count();
    if let Some(recorded) = recorded_count(history).filter(|count| *count <= carried) {
        return Ok(&run.completed[..recorded]);
    }
    let mut index = 0;
    while index < carried {
        let later = &operations[index + 1..carried];
        let intent = run.completed[index].as_deref();
        let held = on_heap(|| {
            verify_postcondition(
                executor,
                &executor.db_name,
                &operations[index],
                true,
                intent,
                later,
            )
        })
        .await;
        #[cfg(test)]
        let held = match CARRY_READ_FAULT.try_with(|()| ()) {
            Ok(()) => Err(coded(
                "schema_migration_durability_unavailable",
                "injected read failure".to_string(),
            )),
            Err(_) => held,
        };
        match held {
            Ok(_) => index += 1,
            Err(error) if error.code() == Some("schema_migration_postcondition_failed") => {
                // A shorter prefix moves what the operations before it look for.
                carried = index;
                index = 0;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(&run.completed[..carried])
}

/// How many operations the unfinished run says it carries.
fn recorded_count(history: &MigrationHistory) -> Option<usize> {
    if history.unresolved.is_empty() {
        return None;
    }
    history
        .current_run()
        .iter()
        .filter(|event| event.kind == JournalEventKind::OperationIntent)
        .find_map(|event| split_carried(event.evidence.as_deref()).0)
}
