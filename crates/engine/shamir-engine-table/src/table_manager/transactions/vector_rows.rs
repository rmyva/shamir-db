use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use shamir_index::backend::IndexBackend;
use shamir_index::kind::IndexKind;
use shamir_index::state::IndexState;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::table_manager::TableManager;
#[cfg(any(test, feature = "test-util"))]
use crate::table_manager::VectorPutPauseHook;

const VECTOR_PUT_BATCH: usize = 1000;

/// A row and the vector it holds, if any.
type RowImage = (RecordId, Option<Vec<f32>>);

impl TableManager {
    /// Give the log and the graph what the rows of abandoned delta chunks
    /// hold now, then acknowledge them, so the log can be pruned again. One
    /// settlement at a time: a second caller leaves the chunks to the first.
    #[doc(hidden)]
    pub async fn settle_orphan_vector_deltas(
        &self,
        backend: &Arc<dyn IndexBackend>,
    ) -> DbResult<()> {
        let Ok(_flight) = self.vector_settlement.try_lock() else {
            return Ok(());
        };
        let pending = backend.pending_vector_deltas();
        if pending.is_empty() {
            return Ok(());
        }
        let mut settled = Ok(());
        for (idx, ids) in pending {
            // A row that cannot be read keeps only its own chunk.
            let rows = match self.current_vectors(backend, &ids).await {
                Ok(rows) => rows,
                Err(e) => {
                    settled = Err(e);
                    continue;
                }
            };
            // A log or graph that refuses would refuse the next chunk too, and
            // every attempt leaves one more chunk behind: stop at the first.
            if let Err(e) = self.log_rows_again(backend, rows).await {
                settled = Err(e);
                break;
            }
            backend.mark_delta_applied(idx);
        }
        backend.trigger_snapshot_check(&self.info_store);
        settled
    }

    async fn current_vectors(
        &self,
        backend: &Arc<dyn IndexBackend>,
        ids: &[RecordId],
    ) -> DbResult<Vec<RowImage>> {
        let mut rows = Vec::with_capacity(ids.len());
        for &id in ids {
            rows.push((id, self.current_vector(backend, id).await?));
        }
        Ok(rows)
    }

    /// A new chunk from the rows, and the same into the graph. The rows are
    /// looked at afterwards: a write meanwhile is either seen here or logs
    /// its own chunk after this one.
    async fn log_rows_again(
        &self,
        backend: &Arc<dyn IndexBackend>,
        rows: Vec<RowImage>,
    ) -> DbResult<()> {
        let mut rows = rows.into_iter();
        loop {
            let mut pending: Vec<_> = rows.by_ref().take(VECTOR_PUT_BATCH).collect();
            if pending.is_empty() {
                return Ok(());
            }
            while !pending.is_empty() {
                let (puts, removes) = split_vectors(pending);
                let chunk = shamir_index::append_ticket(
                    Arc::clone(backend),
                    &self.info_store,
                    &puts,
                    &removes,
                )
                .await
                .map_err(DbError::from)?;
                if let Some((_, ticket)) = &chunk {
                    // Nobody waits for a settlement.
                    ticket.release_turn();
                }
                backend
                    .promote_graph_batch(&puts, &removes)
                    .await
                    .map_err(DbError::from)?;
                if let Some(idx) = chunk.as_ref().and_then(|(_, ticket)| ticket.delta_idx()) {
                    backend.mark_delta_applied(idx);
                }
                pending = self.rows_changed_since(backend, &puts, &removes).await?;
            }
        }
    }

    /// The rows that no longer hold what was put in, with what they hold.
    async fn rows_changed_since(
        &self,
        backend: &Arc<dyn IndexBackend>,
        puts: &[(RecordId, Vec<f32>)],
        removes: &[RecordId],
    ) -> DbResult<Vec<RowImage>> {
        let applied = puts
            .iter()
            .map(|(id, vector)| (*id, Some(vector)))
            .chain(removes.iter().map(|id| (*id, None)));
        let mut changed = Vec::new();
        for (id, vector) in applied {
            let latest = self.current_vector(backend, id).await?;
            if latest.as_ref() != vector {
                changed.push((id, latest));
            }
        }
        Ok(changed)
    }

    /// [`Self::settle_orphan_vector_deltas`] of every vector index, for a
    /// direct write that has given its row lock back. Its own write stands
    /// whatever happens here, so a failure is logged only.
    pub(crate) async fn settle_pending_vector_deltas(&self) {
        for backend in self.index2_registry.all_backends().await {
            let descriptor = backend.descriptor();
            if matches!(descriptor.kind, IndexKind::Vector(_))
                && self.index2_registry.state_of(descriptor.id).await == Some(IndexState::Ready)
            {
                if let Err(e) = self.settle_orphan_vector_deltas(&backend).await {
                    log::warn!(
                        "table '{}': abandoned vector delta not settled: {e}",
                        self.name()
                    );
                }
            }
        }
    }

    /// Change the graph for rows whose locks the caller does not hold, and
    /// look at each row afterwards. A row is finished when its cell still has
    /// `version`, or when it holds what was put in, read after the change.
    ///
    /// `vecs` and `deleted` are the image of the commit `version`; with
    /// `version == 0` there is none and only the rows are asked.
    #[doc(hidden)]
    pub async fn put_row_vectors(
        &self,
        backend: &Arc<dyn IndexBackend>,
        version: u64,
        vecs: &[(RecordId, Vec<f32>)],
        deleted: &[RecordId],
    ) -> DbResult<()> {
        let mvcc = self.mvcc_store_ref();
        // Spares the row read; it never decides to leave a row out.
        let is_own = |id: &RecordId| {
            version != 0 && mvcc.is_some_and(|store| store.version_of(id.as_bytes()) == version)
        };
        // Each row once; an upsert beats a delete.
        let mut rows: BTreeMap<RecordId, Option<&Vec<f32>>> =
            deleted.iter().map(|id| (*id, None)).collect();
        rows.extend(vecs.iter().map(|(id, vector)| (*id, Some(vector))));

        let mut entries = rows.into_iter();
        loop {
            let batch: Vec<_> = entries.by_ref().take(VECTOR_PUT_BATCH).collect();
            if batch.is_empty() {
                return Ok(());
            }

            let mut pending = Vec::with_capacity(batch.len());
            for (id, staged) in batch {
                let vector = if is_own(&id) {
                    staged.cloned()
                } else {
                    self.current_vector(backend, id).await?
                };
                pending.push((id, vector));
            }

            #[cfg(any(test, feature = "test-util"))]
            self.fire_vector_put_hook().await;

            // A further round holds only rows written since the previous one.
            while !pending.is_empty() {
                let (puts, removes) = split_vectors(pending);
                backend
                    .promote_graph_batch(&puts, &removes)
                    .await
                    .map_err(DbError::from)?;

                pending = Vec::new();
                let applied = puts
                    .iter()
                    .map(|(id, vector)| (*id, Some(vector)))
                    .chain(removes.iter().map(|id| (*id, None)));
                for (id, vector) in applied {
                    if is_own(&id) {
                        continue;
                    }
                    let latest = self.current_vector(backend, id).await?;
                    if latest.as_ref() != vector {
                        pending.push((id, latest));
                    }
                }
            }
        }
    }

    async fn current_vector(
        &self,
        backend: &Arc<dyn IndexBackend>,
        id: RecordId,
    ) -> DbResult<Option<Vec<f32>>> {
        match self.get_applied_bytes(id).await? {
            Some(bytes) => {
                let row = InnerValue::from_bytes(&bytes)
                    .map_err(|error| DbError::Codec(error.to_string()))?;
                Ok(backend.vector_of(&row))
            }
            None => Ok(None),
        }
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn pause_next_vector_put(
        &self,
        reached: Arc<tokio::sync::Notify>,
        resume: Arc<tokio::sync::Notify>,
    ) {
        self.vector_put_pause_hook
            .store(Some(Arc::new(VectorPutPauseHook { reached, resume })));
    }

    #[cfg(any(test, feature = "test-util"))]
    async fn fire_vector_put_hook(&self) {
        if let Some(hook) = self.vector_put_pause_hook.swap(None) {
            hook.reached.notify_one();
            hook.resume.notified().await;
        }
    }
}

type RowVectors = (Vec<(RecordId, Vec<f32>)>, Vec<RecordId>);

fn split_vectors(rows: Vec<RowImage>) -> RowVectors {
    let mut puts = Vec::new();
    let mut removes = Vec::new();
    for (id, vector) in rows {
        match vector {
            Some(vector) => puts.push((id, vector)),
            None => removes.push(id),
        }
    }
    (puts, removes)
}
