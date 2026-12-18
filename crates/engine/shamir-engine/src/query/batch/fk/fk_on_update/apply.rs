use bytes::Bytes;

use shamir_query_types::batch::BatchError;
use shamir_query_types::read::FieldId;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::table::TableManager;

use super::helpers::qv_to_inner_scalar;
use super::plan::{FkUpdatePlan, PendingMutation};

/// Apply the on-update fan-out plan inside the tx.
///
/// Executes all pending child mutations (field updates + setnull) in order.
/// No resolver needed — the plan carries pre-resolved `TableManager` handles.
pub(crate) async fn apply_fk_update_plan(
    plan: FkUpdatePlan,
    tx: &mut shamir_tx::TxContext,
    alias: &str,
) -> Result<(), BatchError> {
    if plan.is_empty() {
        return Ok(());
    }

    for mutation in plan.mutations {
        match mutation {
            PendingMutation::UpdateField {
                table,
                id,
                child_path,
                field_label,
                new_value,
            } => {
                update_child_field(&table, id, &child_path, &field_label, &new_value, tx, alias)
                    .await?;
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

// ── Child field mutation (in-tx) ─────────────────────────────────────────────

/// Update a child row's field to `new_value` via an in-tx byte-merge.
///
/// Reads the current row bytes, replaces the field value with the new scalar,
/// and stages the update via `update_tx_bytes`.  Mirrors `set_child_field_null`
/// but with an arbitrary new scalar instead of Null.
async fn update_child_field(
    table: &TableManager,
    id: RecordId,
    child_path: &[u64],
    _field_label: &str,
    new_value: &QueryValue,
    tx: &mut shamir_tx::TxContext,
    alias: &str,
) -> Result<(), BatchError> {
    // A nested child path needs a nested-map update primitive that does not
    // exist in this write set (`InnerValue::Map` exposes only top-level
    // `insert` via `replace_field`). Fail closed with the exact API need —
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
                message: format!("fk_on_update: read failed: {e}"),
                code: Some("fk_on_update".to_string()),
            }
        })?
        .ok_or_else(|| BatchError::QueryError {
            alias: alias.to_string(),
            message: format!("fk_on_update: row {:?} not found", id),
            code: Some("fk_on_update".to_string()),
        })?;

    let new_inner = qv_to_inner_scalar(new_value);
    let new_bytes =
        replace_field(&old_bytes, field_id, new_inner).map_err(|e| BatchError::QueryError {
            alias: alias.to_string(),
            message: format!("fk_on_update: merge failed: {e}"),
            code: Some("fk_on_update".to_string()),
        })?;

    // #1205: `replace_field` only overwrites an existing key's value (no
    // new map keys) — not captured at this call site regardless, so leave
    // A8's decode fallback in effect (`ids_captured = false`).
    table
        .update_tx_bytes(id, &old_bytes, new_bytes, tx, false)
        .await
        .map_err(|e| {
            if crate::query::batch::exec_scope::is_request_cancelled(&e) {
                return BatchError::Cancelled;
            }
            BatchError::QueryError {
                alias: alias.to_string(),
                message: format!("fk_on_update: update_tx_bytes failed: {e}"),
                code: Some("fk_on_update".to_string()),
            }
        })?;

    Ok(())
}

/// Set a child row's field to Null via an in-tx update.
///
/// Mirrors `fk_actions::set_child_field_null` exactly — kept local so the
/// on-update path is self-contained and does not reach into the delete-path's
/// private helpers.
async fn set_child_field_null(
    table: &TableManager,
    id: RecordId,
    child_path: &[u64],
    _field_label: &str,
    tx: &mut shamir_tx::TxContext,
    alias: &str,
) -> Result<(), BatchError> {
    // Nested-path fail-closed guard — see `update_child_field`.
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
                message: format!("fk_on_update: set_null read failed: {e}"),
                code: Some("fk_on_update".to_string()),
            }
        })?
        .ok_or_else(|| BatchError::QueryError {
            alias: alias.to_string(),
            message: format!("fk_on_update: set_null row {:?} not found", id),
            code: Some("fk_on_update".to_string()),
        })?;

    let new_bytes = replace_field(&old_bytes, field_id, InnerValue::Null).map_err(|e| {
        BatchError::QueryError {
            alias: alias.to_string(),
            message: format!("fk_on_update: set_null merge failed: {e}"),
            code: Some("fk_on_update".to_string()),
        }
    })?;

    // #1205: same as above — `replace_field` overwrites an existing key's
    // value only, but this call site doesn't capture ids, so leave A8's
    // decode fallback in effect (`ids_captured = false`).
    table
        .update_tx_bytes(id, &old_bytes, new_bytes, tx, false)
        .await
        .map_err(|e| {
            if crate::query::batch::exec_scope::is_request_cancelled(&e) {
                return BatchError::Cancelled;
            }
            BatchError::QueryError {
                alias: alias.to_string(),
                message: format!("fk_on_update: set_null update_tx_bytes failed: {e}"),
                code: Some("fk_on_update".to_string()),
            }
        })?;

    Ok(())
}

/// Produce a new storage-bytes map with `field_id` set to `new_value`.
///
/// Generalization of `fk_actions::null_out_field` to any scalar `InnerValue`.
fn replace_field(
    old_bytes: &Bytes,
    field_id: u64,
    new_value: InnerValue,
) -> Result<Bytes, shamir_storage::error::DbError> {
    let mut tree = InnerValue::from_bytes(old_bytes.clone()).map_err(|e| {
        shamir_storage::error::DbError::Codec(format!("fk_on_update replace_field decode: {e}"))
    })?;
    if let InnerValue::Map(ref mut m) = tree {
        let key = shamir_types::core::interner::InternerKey::new(field_id);
        m.insert(key, new_value);
    }
    tree.to_bytes().map_err(|e| {
        shamir_storage::error::DbError::Codec(format!("fk_on_update replace_field encode: {e}"))
    })
}

/// Guard: a nested child FK path (len > 1) cannot be written through this
/// write set — there is no nested-map update primitive (`replace_field`/
/// `null_out_field` only insert at the TOP level of `InnerValue::Map`).
/// Returns the single path segment for flat paths; fails closed (with the
/// exact API need) rather than silently writing the leading segment of a
/// nested path.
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
             or a path-aware `replace_field`) — refusing to silently write the top-level \
             leading segment {:?}",
            child_path,
            child_path.first().copied(),
        ),
    ))
}

pub(super) async fn field_is_nullable(table: &TableManager, field_id: u64) -> bool {
    let Some(field_id) = FieldId::new(field_id) else {
        return false;
    };
    let bindings = table.validator_bindings();
    let registry = match table.validator_registry_ref() {
        Some(r) => r,
        None => return false, // No registry → can't confirm nullable → fail closed.
    };

    for binding in bindings.iter() {
        let validator = match registry.get_by_id(&binding.validator_id) {
            Some(v) => v,
            None => continue,
        };
        if let Some(nullable) = validator.nullable_for_field(field_id) {
            return nullable;
        }
    }

    // No validator declared this field → assume NOT nullable (fail closed).
    false
}
