use shamir_query_types::batch::BatchError;
use shamir_tx::TxContext;

use super::plan::FkUpdatePlan;
use crate::query::batch::fk::child_rows::{write_key, Rule};

/// Write the planned keys into the child rows.
pub(crate) async fn apply_fk_update_plan(
    plan: FkUpdatePlan,
    tx: &mut TxContext,
    alias: &str,
) -> Result<(), BatchError> {
    let rule = Rule {
        code: "fk_on_update",
        alias,
    };
    for change in plan.changes {
        write_key(rule, &change.table, change.id, &change.path, change.key, tx).await?;
    }
    Ok(())
}
