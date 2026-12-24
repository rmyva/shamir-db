//! `ON DELETE RESTRICT`: a parent row cannot go while a child row refers to it.
//!
//! The child rows are read as the transaction sees them, its own changes
//! included: a child deleted earlier in the same transaction does not hold the
//! parent, a child inserted there does.
//!
//! ## Two transactions at once
//!
//! Both orders end in a conflict and never in a reference to nothing:
//!
//! - the child commits first: the delete recorded the child table in
//!   `TxContext::record_ri_barrier`, the child published its commit
//!   (`require_footprint_if_fk_child`), and the delete is refused;
//! - the delete commits first: the child recorded the parent row its check
//!   found (`TxContext::record_parent_ref`), and its commit is refused.
//!
//! A single operation outside a transaction is repeated a limited number of
//! times by the server (`retry_on_tx_conflict`).

use bytes::Bytes;

use shamir_query_types::admin::FkAction;
use shamir_query_types::batch::BatchError;
use shamir_query_types::TableRef;
use shamir_tx::TxContext;
use shamir_types::types::record_id::RecordId;

use super::child_rows::{keys_of, path_label, Probe, Rule};
use crate::query::batch::BatchResolver;
use crate::repo::fk_reverse_cache::ReverseFkEntry;

/// Refuse to delete `rows` of `parent` while a child row refers to one of them
/// by a key with `on_delete = Restrict`.
pub(crate) async fn check_fk_restrict(
    resolver: &dyn BatchResolver,
    parent: &TableRef,
    rows: &[(RecordId, Bytes)],
    alias: &str,
    tx: &TxContext,
) -> Result<(), BatchError> {
    let rule = Rule {
        code: "fk_restrict",
        alias,
    };
    let references = rule.references(resolver, parent).await?;
    check_references(resolver, parent, &references, rows, alias, tx).await
}

/// [`check_fk_restrict`] for references that are already known.
pub(super) async fn check_references(
    resolver: &dyn BatchResolver,
    parent: &TableRef,
    references: &[ReverseFkEntry],
    rows: &[(RecordId, Bytes)],
    alias: &str,
    tx: &TxContext,
) -> Result<(), BatchError> {
    let rule = Rule {
        code: "fk_restrict",
        alias,
    };
    let restricting: Vec<&ReverseFkEntry> = references
        .iter()
        .filter(|reference| reference.on_delete == FkAction::Restrict)
        .collect();
    if restricting.is_empty() || rows.is_empty() {
        return Ok(());
    }
    let fields: Vec<u64> = restricting
        .iter()
        .map(|reference| reference.parent_ref_field.get())
        .collect();
    let keys = keys_of(rows, &fields).map_err(|e| rule.error("parent scan failed", &e))?;

    for reference in restricting {
        let Some(keys) = keys.get(&reference.parent_ref_field.get()) else {
            continue;
        };
        let child = rule
            .child_table(resolver, &parent.repo, &reference.child_table)
            .await?;
        let probes: Vec<Probe<'_>> = keys
            .iter()
            .map(|key| Probe {
                path: &reference.child_field,
                key,
            })
            .collect();
        let holding = rule
            .rows_holding(&child, &probes, true, "child", tx)
            .await?;
        if !holding.is_empty() {
            return Err(BatchError::query_coded(
                alias,
                "fk_restrict",
                format!(
                    "cannot delete from '{}': row is still referenced by '{}.{}'",
                    parent.table,
                    reference.child_table,
                    path_label(&child, &reference.child_field).await,
                ),
            ));
        }
    }
    Ok(())
}
