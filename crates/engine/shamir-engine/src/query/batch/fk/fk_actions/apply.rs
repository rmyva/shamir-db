use shamir_query_types::batch::BatchError;
use shamir_tx::TxContext;
use shamir_types::types::value::InnerValue;

use super::plan::{CascadePlan, Mutation};
use crate::query::batch::fk::child_rows::{write_key, Rule};

/// Apply the plan in its order.
pub(crate) async fn apply_cascade_plan(
    plan: CascadePlan,
    tx: &mut TxContext,
    alias: &str,
) -> Result<(), BatchError> {
    let rule = Rule {
        code: "fk_actions",
        alias,
    };
    for mutation in plan.mutations {
        match mutation {
            Mutation::Delete { table, id } => {
                table
                    .delete_tx(id, Some(tx))
                    .await
                    .map_err(|e| rule.error("cascade delete_tx failed", &e))?;
            }
            Mutation::SetNull { table, id, path } => {
                write_key(rule, &table, id, &path, InnerValue::Null, tx).await?;
            }
        }
    }
    Ok(())
}
