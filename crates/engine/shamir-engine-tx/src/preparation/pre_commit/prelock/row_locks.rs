//! Row locks of a commit.

use bytes::Bytes;
use shamir_tx::repo_tx_gate::VisibleOutcome;
use shamir_tx::{CancelHandle, TxContext, WaitState};
use shamir_types::types::record_id::RecordId;
use tokio::sync::OwnedMutexGuard;

use crate::tx::commit::core::RepoCore;
use crate::tx::commit::TxError;

fn vector_rows(tx: &TxContext, token: u64) -> impl Iterator<Item = &RecordId> {
    tx.staged_vectors_for(token)
        .unwrap_or_default()
        .iter()
        .map(|(rid, _)| rid)
        .chain(tx.staged_vector_deletes_for(token).unwrap_or_default())
}

/// Lock every staged row of an indexed table, so that no other write of the
/// row, a commit or a direct one, runs between reading its current value and
/// writing its index entries.
///
/// The rows of a table without indexes are locked too, unless all of them are
/// new: another commit may have to find out whether a row has changed (see
/// [`refuse_changed_rows`]).
///
/// Of the `locked_tables` (sorted), which this commit holds whole, only those
/// with a unique index need no row locks: all their writers take the table
/// lock. The others were taken because of a running DDL, and a writer that
/// began before it or after it holds its row and not the table.
///
/// Tables and rows are taken in one order by every commit, after all table
/// locks, and a commit that holds row locks waits for no table lock; neither
/// does a direct write, which holds one row: no cycle is possible.
pub(super) async fn lock_staged_rows(
    tx: &TxContext,
    repo: &RepoCore,
    locked_tables: &[u64],
    cancel: Option<&CancelHandle>,
) -> Result<Vec<OwnedMutexGuard<()>>, TxError> {
    let mut tables: Vec<u64> = tx
        .write_set
        .iter()
        .filter(|(_, staging)| !staging.is_empty())
        .map(|(token, _)| *token)
        .chain(tx.staged_vectors.keys().copied())
        .chain(tx.staged_vector_deletes.keys().copied())
        .collect();
    tables.sort_unstable();
    tables.dedup();

    let mut guards = Vec::new();
    for token in tables {
        let Some(table) = repo.table_by_token_if_live(token).await else {
            continue;
        };
        // Neither changes while this commit holds the table.
        if locked_tables.binary_search(&token).is_ok()
            && table.index_manager_ref().has_unique_indexes()
        {
            continue;
        }
        // A sidecar may target an existing row even in an implicit commit.
        if !table.has_any_index()
            && tx.implicit
            && !tx.rows_are_guarded()
            && vector_rows(tx, token).next().is_none()
        {
            continue;
        }
        let vectors = vector_rows(tx, token).map(|rid| rid.as_bytes().as_slice());
        let data = tx
            .write_set
            .get(&token)
            .into_iter()
            .flat_map(|staging| staging.keys())
            .map(|key| key.as_slice());
        // One stripe pass sorts and deduplicates even overlapping sources.
        let rows = data.chain(vectors);
        // Borrowed stripes: the caller clones a stripe only when it takes the
        // lock, once for the immediate `try_lock_owned` and once more only
        // when it must wait (`try_lock_owned` consumes the owner even on
        // failure). Order, `WaitState::Lock` registration and cancellation
        // priority are unchanged.
        for lock in table.row_commit_locks().of_rows_borrowed(rows) {
            let guard = match lock.clone().try_lock_owned() {
                Ok(guard) => guard,
                Err(_) => match cancel {
                    Some(cancel) => {
                        let _park = cancel.park(WaitState::Lock);
                        tokio::select! {
                            biased;
                            _ = cancel.wait_cancelled() => return Err(TxError::Cancelled),
                            guard = lock.clone().lock_owned() => guard,
                        }
                    }
                    None => lock.clone().lock_owned().await,
                },
            };
            guards.push(guard);
        }
    }
    Ok(guards)
}

/// The newest commit that broke off after its WAL frame, is not applied yet and
/// writes a row staged here. Asked under the locks of the rows.
pub(super) fn unreplayed_commit_of_staged_rows(tx: &TxContext, repo: &RepoCore) -> Option<u64> {
    let gate = repo.initialized_tx_gate()?;
    gate.unreplayed_commit_of(|table, row| {
        tx.write_set
            .get(&table)
            .is_some_and(|staging| staging.staged_op(row.as_bytes()).is_some())
            || vector_rows(tx, table).any(|rid| rid == row)
    })
}

/// Wait until there is none. Without the locks of the commit: the drain needs
/// them. Also ends when nobody waits for the request any more: one that has
/// committed before refuses a cancellation, and a server that stops waits for it.
pub(super) async fn await_replayed_rows(
    tx: &TxContext,
    repo: &RepoCore,
    cancel: Option<&CancelHandle>,
) -> Result<(), TxError> {
    let Some(gate) = repo.initialized_tx_gate() else {
        return Ok(());
    };
    let who = format!("a commit in repository '{}'", repo.name());
    let replayed = gate.await_replayed(who, |_| unreplayed_commit_of_staged_rows(tx, repo));
    let outcome = match cancel.or_else(|| tx.cancel_handle()) {
        Some(cancel) => {
            let _park = cancel.park(WaitState::Lock);
            tokio::select! {
                biased;
                _ = cancel.wait_given_up() => return Err(TxError::Cancelled),
                outcome = replayed => outcome,
            }
        }
        None => replayed.await,
    };
    match outcome {
        VisibleOutcome::Visible => Ok(()),
        VisibleOutcome::ReopenRequired => Err(TxError::WalRequiresReopen),
    }
}

/// Refuse the commit of a transaction that guards its rows when another commit
/// wrote one of them after it was read. Asked under the locks of the rows.
pub(super) async fn refuse_changed_rows(tx: &TxContext, repo: &RepoCore) -> Result<(), TxError> {
    if !tx.rows_are_guarded() {
        return Ok(());
    }
    for (&token, staging) in &tx.write_set {
        let Some(table) = repo.table_by_token_if_live(token).await else {
            continue;
        };
        let Some(versions) = table.mvcc_store_ref() else {
            continue;
        };
        for key in staging.keys() {
            let read = RecordId::try_from_bytes(key.as_slice())
                .map_or(tx.snapshot_version, |row| tx.row_read_version(token, row));
            if versions.version_of(key.as_slice()) > read {
                repo.tx_metrics().on_tx_aborted_ssi();
                return Err(TxError::SsiConflict {
                    key: Bytes::copy_from_slice(key.as_slice()),
                });
            }
        }
    }
    Ok(())
}
