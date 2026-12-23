//! Phase 5a: the data half of a commit's materialization.

#[cfg(any(test, feature = "test-util"))]
use std::sync::atomic::Ordering::SeqCst;
use std::sync::Arc;

use shamir_storage::error::DbError;
use shamir_storage::types::{KvOp, Store};
use shamir_tx::TxContext;

#[cfg(any(test, feature = "test-util"))]
use super::commit_phases::{
    FAIL_PHASE_5A_TABLE_TOKEN, FAIL_PHASE_5A_TRANSIENT_REMAINING, FAIL_PHASE_5A_TRANSIENT_TX_ID,
    FAIL_PHASE_5A_TX_ID,
};
use crate::tx::commit::core::RepoCore;

/// One table's `(token, base, ops)`.
type DataBatch = (u64, Arc<dyn Store>, Vec<KvOp>);

/// Drain each table's `StagingStore` into an owned [`DataBatch`]. Done once up
/// front so a bounded retry re-applies the SAME ops (idempotent at the data
/// layer). Empty batches are dropped.
pub(crate) fn collect_data_batches(tx: &mut TxContext) -> Vec<DataBatch> {
    let mut out = Vec::with_capacity(tx.write_set.len());
    for (table_id, staging) in std::mem::take(&mut tx.write_set) {
        let base = staging.base().clone();
        let ops = staging.drain();
        if ops.is_empty() {
            continue;
        }
        out.push((table_id, base, ops));
    }
    out
}

/// Apply one table's data ops (Phase 5a). Routes through MvccStore when
/// the table is registered in `per_table_mvcc`, else `base.transact`.
///
/// P2 perf fix (audit 4.7): takes `&[KvOp]`, not an owned `Vec`. The MVCC
/// arm (`apply_committed_visible`) only ever reads the slice, so the
/// common (attached-table) path needs zero clone at all — callers used to
/// pay a full deep-copy of the per-table op batch (record bodies
/// included) on EVERY commit, purely to satisfy this signature, when the
/// clone was almost never actually needed. Only the rare non-MVCC arm
/// (`base.transact`) needs ownership, since `Store::transact` takes
/// `Vec<KvOp>` by its trait signature — that clone is confined to that
/// cold path and paid only there.
pub(crate) async fn apply_data_batch(
    repo: &RepoCore,
    table_id: u64,
    base: Arc<dyn Store>,
    ops: &[KvOp],
    commit_version: u64,
    snapshot_version: u64,
    _tx_id: u64,
) -> Result<(), DbError> {
    // Test-only failure injection (audit MED): simulate a persistent Phase
    // 5a storage error for a SPECIFIC `(table_token, tx_id)` so a tx writing
    // several tables can have exactly its second table's data write fail —
    // the partial cross-table materialization the audit flagged. Both
    // registers must match; armed via `FAIL_PHASE_5A_TX_ID` +
    // `FAIL_PHASE_5A_TABLE_TOKEN`.
    #[cfg(any(test, feature = "test-util"))]
    {
        let armed_tx = FAIL_PHASE_5A_TX_ID.load(SeqCst);
        let armed_token = FAIL_PHASE_5A_TABLE_TOKEN.load(SeqCst);
        if _tx_id != 0 && armed_tx == _tx_id && armed_token == table_id {
            return Err(DbError::Internal(format!(
                "injected Phase 5a (data) failure for tx {_tx_id} table {table_id}"
            )));
        }
    }

    // Test-only failure injection (P2 perf fix regression, audit 4.7): fail
    // exactly `FAIL_PHASE_5A_TRANSIENT_REMAINING` attempts for the matching
    // tx, then let the call through for real — proves `retry_materialize`
    // recovers (not just defers) with the borrowed `&[KvOp]` signature.
    #[cfg(any(test, feature = "test-util"))]
    {
        if _tx_id != 0 && FAIL_PHASE_5A_TRANSIENT_TX_ID.load(SeqCst) == _tx_id {
            let decremented = FAIL_PHASE_5A_TRANSIENT_REMAINING.fetch_update(SeqCst, SeqCst, |r| {
                if r > 0 {
                    Some(r - 1)
                } else {
                    None
                }
            });
            if decremented.is_ok() {
                return Err(DbError::Internal(format!(
                    "injected TRANSIENT Phase 5a (data) failure for tx {_tx_id} table {table_id}"
                )));
            }
        }
    }

    // DEADLOCK FIX (same class as #589 / `cells` map commit `7a4abf62`,
    // H1+H2 commit `621776bd`): `read_sync`, NOT `read_async`. The
    // `per_table_mvcc` map is also touched SYNCHRONOUSLY — `read_sync`
    // (version_provider.rs, EVERY Serializable `validate_read_set` commit),
    // `get_sync` (commit.rs pessimistic-lock release; rename-table) and
    // `iter_sync` (flush_all_history; drainer F6a overlay GC) — and
    // EXCLUSIVELY by `insert_sync` (table attach) / `remove_sync` (drop
    // table). `read_async`'s wait is lock-HANDOFF: saa grants the shared
    // bucket lock to the suspended reader TASK, which then holds it while
    // unpolled in tokio's run queue. A DDL exclusive writer (attach/drop)
    // racing sustained commit/drain traffic can park every worker in
    // `read_sync`/`get_sync`/`insert_sync` behind that unpolled reader →
    // whole-runtime deadlock. `read_sync`'s bucket lock is held only by a
    // RUNNING thread for a few instructions (an `Arc::clone`), bounding
    // every wait. The fn stays `async`; this call no longer suspends.
    let mvcc_found = repo
        .per_table_mvcc()
        .read_sync(&table_id, |_, mvcc| Arc::clone(mvcc));
    match mvcc_found {
        // D2 P1d-2b CUTOVER: the ack-path writes ONLY the in-memory visible
        // half (overlay + cell + floor). It no longer writes `history` inline
        // — the background `Drainer` (replaying the durable WAL entry via
        // `write_committed_to_history`) is now the SOLE history writer. The WAL
        // entry (Phase 4, already durable) is the source of truth; the overlay
        // holds the single RAM copy of the value until the drainer makes it
        // durable. Crash before drain ⇒ inflight WAL ⇒ recovery replays.
        Some(mvcc) => {
            // A retry applies the same version again and finds nothing short.
            let short = mvcc.apply_committed_visible_since(ops, commit_version, snapshot_version);
            if short > 0 {
                // Rare: boxed, so the hot path's future does not grow.
                Box::pin(count_removed_meanwhile(repo, table_id, short)).await;
            }
            Ok(())
        }
        // Non-MVCC tables (system / test) have NO overlay and are NOT drained
        // — they have no version-log. Keep the direct durable write inline:
        // this is the rare unattached-table path, and its data is replayed
        // from the WAL on recovery exactly as before the cutover. `transact`
        // needs ownership (`Store::transact(Vec<KvOp>)`); the clone is paid
        // ONLY on this cold, unattached-table path.
        None => base.transact(ops.to_vec()).await,
    }
}

/// Add back to the record count what this commit's delta subtracts, or omits,
/// for records another commit removed after its snapshot. Runs before the
/// delta is applied, so the count never dips below the records that live.
async fn count_removed_meanwhile(repo: &RepoCore, table_id: u64, records: u64) {
    let added = match repo.table_by_token(table_id).await {
        Ok(Some(table)) => table.counter().increment(records as i64).await,
        Ok(None) => Ok(()),
        Err(e) => Err(e),
    };
    if let Err(e) = added {
        log::warn!("table {table_id}: record count not corrected by {records}: {e}");
    }
}
