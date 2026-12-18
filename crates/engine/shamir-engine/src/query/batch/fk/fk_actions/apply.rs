use shamir_query_types::batch::BatchError;
use shamir_types::types::record_id::RecordId;

use crate::table::TableManager;

use super::helpers::null_out_field;
use super::plan::{CascadePlan, PendingMutation};

/// Apply the cascade/setnull plan inside the tx.
///
/// Executes all pending mutations (deletes + setnull updates) in order.
/// No resolver needed — the plan carries pre-resolved `TableManager` handles.
pub(crate) async fn apply_cascade_plan(
    plan: CascadePlan,
    tx: &mut shamir_tx::TxContext,
    alias: &str,
) -> Result<(), BatchError> {
    if plan.is_empty() {
        return Ok(());
    }

    for mutation in plan.mutations {
        match mutation {
            PendingMutation::Delete { table, id } => {
                table.delete_tx(id, Some(tx)).await.map_err(|e| {
                    if crate::query::batch::exec_scope::is_request_cancelled(&e) {
                        return BatchError::Cancelled;
                    }
                    BatchError::QueryError {
                        alias: alias.to_string(),
                        message: format!("fk_actions: cascade delete_tx failed: {e}"),
                        code: Some("fk_actions".to_string()),
                    }
                })?;
            }
            PendingMutation::SetNull {
                table,
                id,
                child_path,
                field_label,
            } => {
                set_child_field_null(&table, id, &child_path, &field_label, tx, alias).await?;
            }
        }
    }

    Ok(())
}

/// Guard: a nested child FK path (len > 1) cannot be written through this
/// write set — there is no nested-map update primitive (`null_out_field`
/// only inserts at the top level of `InnerValue::Map`). Returns the single
/// path segment for flat paths; fails closed (with the exact API need)
/// rather than silently writing the leading segment of a nested path.
fn require_flat_path(child_path: &[u64], alias: &str) -> Result<u64, BatchError> {
    if child_path.len() == 1 {
        return Ok(child_path[0]);
    }
    Err(BatchError::query_coded(
        alias.to_string(),
        "fk_nested_path_write_unsupported",
        format!(
            "FK child action targets a NESTED numeric path {:?}; this write set has no \
             nested-map update primitive (needs e.g. `InnerValue::set_at(path, value)` \
             or a path-aware `null_out_field`) — refusing to silently write the \
             top-level leading segment {:?}",
            child_path,
            child_path.first().copied(),
        ),
    ))
}

/// Set a child row's field to Null via an in-tx update.
///
/// `field_id` is the schema-authoritative numeric id carried by the plan
/// (from the child's own FK declaration) — no name→id interner lookup;
/// `field_label` is the reverse-cache's best-effort display name (may be
/// empty for a never-interned child field), used only in error messages.
async fn set_child_field_null(
    table: &TableManager,
    id: RecordId,
    child_path: &[u64],
    _field_label: &str,
    tx: &mut shamir_tx::TxContext,
    alias: &str,
) -> Result<(), BatchError> {
    // A nested child path needs a nested-map update primitive that does not
    // exist in this write set (`null_out_field` inserts only at the TOP
    // level of `InnerValue::Map`). Fail closed with the exact API need —
    // NEVER silently write the top-level leading segment.
    let field_id = require_flat_path(child_path, alias)?;
    let old_bytes = table
        .read_one_tx_bytes(id, Some(&*tx))
        .await
        .map_err(|e| {
            if crate::query::batch::exec_scope::is_request_cancelled(&e) {
                return BatchError::Cancelled;
            }
            BatchError::QueryError {
                alias: alias.to_string(),
                message: format!("fk_actions: set_null read failed: {e}"),
                code: Some("fk_actions".to_string()),
            }
        })?
        .ok_or_else(|| BatchError::QueryError {
            alias: alias.to_string(),
            message: format!("fk_actions: set_null row {:?} not found", id),
            code: Some("fk_actions".to_string()),
        })?;

    let new_bytes = null_out_field(&old_bytes, field_id).map_err(|e| BatchError::QueryError {
        alias: alias.to_string(),
        message: format!("fk_actions: set_null merge failed: {e}"),
        code: Some("fk_actions".to_string()),
    })?;

    // #1205: `new_bytes` nulls out an existing field id (not captured at
    // this call site) — leave A8's decode fallback in effect for this
    // table (`ids_captured = false`).
    table
        .update_tx_bytes(id, &old_bytes, new_bytes, tx, false)
        .await
        .map_err(|e| {
            if crate::query::batch::exec_scope::is_request_cancelled(&e) {
                return BatchError::Cancelled;
            }
            BatchError::QueryError {
                alias: alias.to_string(),
                message: format!("fk_actions: set_null update_tx_bytes failed: {e}"),
                code: Some("fk_actions".to_string()),
            }
        })?;

    Ok(())
}
