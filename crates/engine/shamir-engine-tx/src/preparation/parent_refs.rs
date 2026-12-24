//! Commit-time check of the parent rows this transaction's foreign keys rely on.

use bytes::Bytes;
use shamir_storage::error::{DbError, DbResult};
use shamir_tx::TxContext;
use shamir_types::core::interner::InternerKey;
use shamir_types::record_view::{scalar_ref_numeric_eq, RecordRef};
use shamir_types::types::numeric_key::numeric_eq_values;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::tx::commit::core::RepoCore;
use crate::tx::commit::TxError;

/// Refuse the commit when a parent row that a foreign-key check found has been
/// deleted or has taken another key since.
///
/// Runs under the commit lock: a parent that goes later sees the children of
/// this transaction and is refused itself. A row nobody wrote since the
/// snapshot costs one lookup of its version.
pub(in crate::tx) async fn check_parent_refs(
    tx: &TxContext,
    repo: &RepoCore,
) -> Result<(), TxError> {
    if tx.parent_refs.is_empty() {
        return Ok(());
    }
    let mut written = Vec::new();
    tx.parent_refs.iter_sync(|&(table, row, field), key| {
        let version = tx
            .version_provider
            .as_ref()
            .and_then(|versions| versions.version_of(table, &row.to_bytes()));
        if version.is_none_or(|version| version > tx.snapshot_version) {
            written.push((table, row, field, key.clone()));
        }
        true
    });
    for (token, row, field, key) in written {
        let holds = match repo.table_by_token_if_live(token).await {
            Some(table) => match table.read_one_tx_bytes(row, None).await? {
                Some(bytes) => holds_key(&bytes, field, &key)?,
                None => false,
            },
            None => false,
        };
        if !holds {
            repo.tx_metrics().on_tx_aborted_phantom();
            return Err(TxError::PhantomConflict {
                dep: format!("parent row of a foreign key (table {token}, field {field})"),
            });
        }
    }
    Ok(())
}

fn holds_key(row: &Bytes, field: u64, key: &QueryValue) -> DbResult<bool> {
    let row: InnerValue =
        InnerValue::from_bytes(row.clone()).map_err(|e| DbError::Codec(e.to_string()))?;
    let path = [InternerKey::new(field)];
    if let Some(scalar) = row.scalar_at(&path) {
        return Ok(scalar_ref_numeric_eq(scalar, key));
    }
    // Decimals and big integers are no borrowed scalars.
    Ok(match row.materialize_at(&path) {
        Some(InnerValue::Dec(held)) => numeric_eq_values(&QueryValue::Dec(held), key),
        Some(InnerValue::Big(held)) => numeric_eq_values(&QueryValue::Big(held), key),
        _ => false,
    })
}
