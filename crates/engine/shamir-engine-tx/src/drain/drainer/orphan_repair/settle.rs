use super::repair::{repair_event, Outcome};
use crate::index2::kind::IndexKind;
use crate::index2::state::IndexState;
use crate::repo::index_undo::record_vector_rows;
use crate::table::TableManager;
use crate::tx::commit::core::RepoCore;
use crate::tx::drainer::{Drainer, WalEntryV2};
use shamir_collections::TFxMap;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::KvOp;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use shamir_wal::WalOpV2;

use std::sync::Arc;

pub(in crate::tx::drain::drainer) struct Promotion {
    backend: Arc<dyn shamir_index::IndexBackend>,
    chunk: Option<u64>,
    turn: Option<shamir_tx::VectorPromoteTicket>,
    table: TableManager,
    version: u64,
    vecs: Vec<(RecordId, Vec<f32>)>,
    deleted: Vec<RecordId>,
}

impl Promotion {
    // Reconcile through the table while the original promote turn is held.
    // A failure drops the ticket, registering the unacknowledged chunk before
    // the next writer can acquire its turn.
    pub(in crate::tx::drain::drainer) async fn apply(self) -> DbResult<()> {
        if let Some(turn) = &self.turn {
            turn.wait_turn().await;
        }
        let applied = self
            .table
            .put_row_vectors(
                &self.backend,
                self.version,
                &self.vecs,
                &self.deleted,
                None,
            )
            .await;
        applied?;
        if let Some(idx) = self.chunk {
            self.backend.mark_delta_applied(idx);
        }
        if let Some(turn) = &self.turn {
            turn.release_turn();
        }
        self.table
            .settle_orphan_vector_deltas(&self.backend, &[])
            .await
    }
}

/// A post-WAL unwind can precede both halves of vector publication. The
/// transaction is gone and a visible read could still return its predecessor.
/// Use the last WAL image per row, separately for each ready vector field.
///
/// Keep this inside locked replay, BEFORE completing the orphan: same-row
/// writers wait for that completion. Graph admission alone cannot protect
/// the unversioned delta stream, so exclude already superseded rows before
/// reserving any chunk. A retry while fenced can only repeat the same image.
pub(in crate::tx::drain::drainer) async fn prepare_vectors(
    repo: &RepoCore,
    table: &TableManager,
    token: u64,
    version: u64,
    ops: &[KvOp],
    pending: &mut Vec<Promotion>,
) -> DbResult<()> {
    let registry = table.index2_registry();
    let mut backends = Vec::new();
    for backend in registry.all_backends().await {
        let descriptor = backend.descriptor();
        if matches!(descriptor.kind, IndexKind::Vector(_))
            && registry.state_of(descriptor.id).await == Some(IndexState::Ready)
        {
            backends.push(backend);
        }
    }
    if backends.is_empty() {
        return Ok(());
    }
    let mvcc = table.mvcc_store_ref();
    let mut rows = TFxMap::default();
    for op in ops {
        let (key, body) = match op {
            KvOp::Set(key, body) => (key, Some(body)),
            KvOp::Remove(key) => (key, None),
        };
        if mvcc.is_some_and(|store| store.version_of(key.as_slice()) > version) {
            continue;
        }
        let id = RecordId::try_from_bytes(key)
            .ok_or_else(|| DbError::Codec("invalid orphan vector row id".into()))?;
        let row = body
            .map(InnerValue::from_bytes)
            .transpose()
            .map_err(|e| DbError::Codec(e.to_string()))?;
        rows.insert(id, row);
    }
    if rows.is_empty() {
        return Ok(());
    }
    let store = table.info_store();
    if repo.has_persistent_wal() {
        repo.note_index_undo(version, token, table.name(), store)
            .await?;
        record_vector_rows(store, version, rows.keys().copied()).await?;
    }
    // Reserve the orphan's turn before any later writer can enter. The
    // ticket stays owned until graph reconciliation and acknowledgement.
    backends.sort_by_key(|backend| backend.descriptor().id);
    for backend in backends {
        let mut vecs = Vec::new();
        let mut deleted = Vec::new();
        for (&id, row) in &rows {
            match row.as_ref().and_then(|row| backend.vector_of(row)) {
                Some(vector) => vecs.push((id, vector)),
                None => deleted.push(id),
            }
        }
        let (chunk, turn) = match shamir_index::append_ticket(
            backend.clone(),
            store,
            &vecs,
            &deleted,
        )
        .await
        .map_err(DbError::from)?
        {
            Some((idx, ticket)) => (Some(idx), Some(ticket)),
            None => (None, None),
        };
        pending.push(Promotion {
            backend,
            chunk,
            turn,
            table: table.clone(),
            version,
            vecs,
            deleted,
        });
    }
    Ok(())
}

/// Data and count of an orphan land apart, so no count taken meanwhile is
/// exact: the tables it changed are counted again on next use.
pub(in crate::tx::drain::drainer) async fn invalidate_counts(
    tables: &TFxMap<u64, TableManager>,
    entry: &WalEntryV2,
) {
    for op in &entry.ops {
        let WalOpV2::CounterDelta {
            table_id_interned, ..
        } = op
        else {
            continue;
        };
        if let Some(table) = tables.get(table_id_interned) {
            if let Err(e) = table.counter().invalidate().await {
                log::warn!("orphan {}: counter: {e}", entry.commit_version);
            }
        }
    }
}

pub(in crate::tx::drain::drainer) async fn settle_event(
    drainer: &Drainer,
    repo: &RepoCore,
    entry: &WalEntryV2,
    orphan_failed: &mut bool,
) -> DbResult<bool> {
    let version = entry.commit_version;
    let outcome = match repair_event(repo, entry).await {
        Ok(outcome) => outcome,
        Err(error) => {
            drainer.record_orphan_failure(orphan_failed, &error);
            log::warn!(
                "drain_step: orphan {version} event repair failed: {error}; leaving pending"
            );
            return Ok(false);
        }
    };
    match outcome {
        Outcome::Repaired => drainer.orphan_repair_metrics.repaired(),
        Outcome::EnqueuePending => {
            // Deferred by a full journal channel: the repair-pending drain
            // lands the event; the orphan itself stays unresolved so a later
            // pass retries it. No failure counters, no gap.
            log::debug!(
                "drain_step: orphan {version} journal channel full; event deferred to \
                 repair-pending; leaving orphan unresolved"
            );
            return Ok(false);
        }
        Outcome::Gap(reason) => {
            if let Err(error) = repo.mark_changefeed_gap(version).await {
                drainer.record_orphan_failure(orphan_failed, &error);
                return Err(error);
            }
            log::warn!("drain_step: orphan {version} remains a GAP: {reason}");
            drainer.orphan_repair_metrics.gap();
        }
    }
    Ok(true)
}
