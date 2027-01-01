use std::collections::BTreeMap;
use std::sync::Arc;

use shamir_index::backend::IndexBackend;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::table_manager::TableManager;
#[cfg(any(test, feature = "test-util"))]
use crate::table_manager::VectorPutPauseHook;

const VECTOR_PUT_BATCH: usize = 1000;

impl TableManager {
    #[doc(hidden)]
    pub async fn settle_orphan_vector_deltas(
        &self,
        backend: &Arc<dyn IndexBackend>,
        additional_ids: &[RecordId],
    ) -> DbResult<()> {
        if !matches!(backend.descriptor().kind, shamir_index::kind::IndexKind::Vector(_)) {
            return Ok(());
        }
        let pending = backend.pending_vector_deltas();
        if pending.is_empty() {
            backend.trigger_snapshot_check(&self.info_store);
            return Ok(());
        }
        let ids: std::collections::BTreeSet<RecordId> = pending
            .iter()
            .flat_map(|(_, ids)| ids.iter().copied())
            .chain(additional_ids.iter().copied())
            .collect();
        let ids: Vec<RecordId> = ids.into_iter().collect();
        self.put_row_vectors(backend, 0, &[], &ids, None).await?;
        for (idx, _) in pending {
            backend.mark_delta_applied(idx);
        }
        backend.trigger_snapshot_check(&self.info_store);
        Ok(())
    }

    /// Drain abandoned vector chunks after the direct row lock is released.
    pub(crate) async fn settle_pending_vector_deltas(
        &self,
        additional_ids: &[RecordId],
    ) -> DbResult<()> {
        for backend in self.index2_registry.all_backends().await {
            if matches!(backend.descriptor().kind, shamir_index::kind::IndexKind::Vector(_))
                && self.index2_registry.state_of(backend.descriptor().id).await
                    == Some(shamir_index::state::IndexState::Ready)
            {
                self.settle_orphan_vector_deltas(&backend, additional_ids).await?;
            }
        }
        Ok(())
    }

    /// Reconcile staged vector rows against current table state and materialize
    /// their graph image. No row locks are held in this post-commit phase.
    #[doc(hidden)]
    pub async fn put_row_vectors(
        &self,
        backend: &Arc<dyn IndexBackend>,
        version: u64,
        vecs: &[(RecordId, Vec<f32>)],
        deleted: &[RecordId],
        ticket: Option<&shamir_tx::VectorPromoteTicket>,
    ) -> DbResult<()> {
        let mvcc = self.mvcc_store_ref();
        let mut rows = BTreeMap::<RecordId, Option<Vec<f32>>>::new();
        for (id, vector) in vecs {
            rows.insert(*id, Some(vector.clone()));
        }
        // An upsert wins if a row appears in both inputs.
        for id in deleted {
            rows.entry(*id).or_insert(None);
        }

        let mut rows = BTreeMap::<RecordId, Option<&Vec<f32>>>::new();
        for (id, vector) in vecs {
            rows.insert(*id, Some(vector));
        }
        // An upsert wins if a row appears in both inputs.
        for id in deleted {
            rows.entry(*id).or_insert(None);
        }

        let mut entries = rows.into_iter();
        loop {
            let batch: Vec<_> = entries.by_ref().take(VECTOR_PUT_BATCH).collect();
            if batch.is_empty() {
                break;
            }

            let mut pending = Vec::with_capacity(batch.len());
            for (id, staged) in batch {
                let current_is_staged = mvcc.is_none_or(|store| {
                    version != 0 && store.version_of(id.as_bytes()) == version
                });
                let vector = if current_is_staged {
                    staged.map(|vector| vector.clone())
                } else {
                    self.current_vector(backend, id).await?
                };
                pending.push((id, vector));
            }

            #[cfg(any(test, feature = "test-util"))]
            self.fire_vector_put_hook().await;

            // Later rounds contain only rows whose image changed after the
            // preceding promotion; each round stays within this input chunk.
            loop {
                let (puts, removes) = split_vectors(pending.into_iter());
                if puts.is_empty() && removes.is_empty() {
                    break;
                }
                if let Some(ticket) = ticket {
                    ticket.promote(&puts, &removes).await.map_err(DbError::Internal)?;
                } else {
                    backend
                        .promote_graph_batch(&puts, &removes)
                        .await
                        .map_err(DbError::from)?;
                }

                let mut next_pending = Vec::new();
                for (id, applied_vector) in &puts {
                    if mvcc.is_none_or(|store| {
                        version != 0 && store.version_of(id.as_bytes()) == version
                    }) {
                        continue;
                    }
                    let latest = self.current_vector(backend, *id).await?;
                    if latest.as_ref() != Some(applied_vector) {
                        next_pending.push((*id, latest));
                    }
                }
                for id in &removes {
                    if mvcc.is_none_or(|store| {
                        version != 0 && store.version_of(id.as_bytes()) == version
                    }) {
                        continue;
                    }
                    let latest = self.current_vector(backend, *id).await?;
                    if latest.is_some() {
                        next_pending.push((*id, latest));
                    }
                }
                if next_pending.is_empty() {
                    break;
                }
                pending = next_pending;
            }
        }
        Ok(())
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

fn split_vectors(
    rows: impl Iterator<Item = (RecordId, Option<Vec<f32>>)>,
) -> (Vec<(RecordId, Vec<f32>)>, Vec<RecordId>) {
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
