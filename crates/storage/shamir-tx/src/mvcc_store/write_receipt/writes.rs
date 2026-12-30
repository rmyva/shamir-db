use bytes::Bytes;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{KvOp, RecordKey};
use std::sync::atomic::Ordering;

use super::{VisibilityState, VisibilityWait, WriteOutcome};
use crate::mvcc_store::ts_key;
use crate::version_codec::encode_version_key;
use crate::version_guard::VersionGuard;
use crate::MvccStore;

// ── #2665: deferred append-only batch completion ────────────────────────────

/// Product of [`MvccStore::set_versioned_many_append_only_prepare`]: the batch
/// is durable in the history log, its cells / ts-index / overlay entries are
/// populated, but every version's guard is still ARMED — the versions are NOT
/// visible yet (the contiguous completion watermark sits below the batch).
/// Consume with [`MvccStore::set_versioned_many_append_only_settle`] or via
/// [`DeferredBatchWrite::complete`].
pub(in crate::mvcc_store) struct PreparedAppendOnlyBatch {
    max_v: u64,
    new_versions: Vec<u64>,
    keys: Vec<RecordKey>,
    guards: Vec<VersionGuard>,
}

impl PreparedAppendOnlyBatch {
    pub(in crate::mvcc_store) fn max_version(&self) -> u64 {
        self.max_v
    }
}

/// Engine-side handle on a prepared-but-not-yet-visible append-only batch.
/// The engine installs its counter, index postings, and SSI footprint before
/// calling `complete`; on metadata failure it records a coarse footprint and
/// completes the durable rows while returning the original error.
#[doc(hidden)]
pub struct DeferredBatchWrite {
    prepared: Option<PreparedAppendOnlyBatch>,
    store: MvccStore,
}

/// `DeferredSingleWrite` settles its visibility guard immediately. The wrapper
/// must therefore be moved to an owned task so cancellation cannot occur after
/// the caller has transferred but before that synchronous settlement.
#[must_use = "complete the deferred write after its dependent metadata is installed"]
pub struct DeferredSingleWrite {
    store: MvccStore,
    key: RecordKey,
    old_version: u64,
    version: u64,
    guard: Option<VersionGuard>,
}

impl DeferredSingleWrite {
    /// Version assigned during prepare; it remains reader-invisible until
    /// [`Self::complete`] commits the guard.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Completion publishes the prepared version and starts its vacuum task.
    pub async fn complete(mut self) -> DbResult<()> {
        let Some(guard) = self.guard.take() else {
            return Ok(());
        };
        guard.commit();
        self.store.inner.gate.mark_durable(self.version);
        if self
            .store
            .vacuum_key(&self.key, self.old_version)
            .await
            .is_err()
        {
            self.store
                .inner
                .vacuum_needs_scan
                .store(true, Ordering::Release);
        }
        Ok(())
    }
}

impl Drop for DeferredSingleWrite {
    fn drop(&mut self) {
        if self.guard.is_some() {
            // A durable row may exist and postings may have partially landed.
            // Never remove it behind those postings; keep the version
            // unsettled and fence this repository until reopen/repair.
            self.store.inner.gate.fence_writes();
        }
    }
}

impl DeferredBatchWrite {
    /// The maximum MVCC version assigned across the batch. Assigned at
    /// prepare time; READER VISIBILITY follows `complete`.
    pub fn max_version(&self) -> u64 {
        self.prepared
            .as_ref()
            .map_or(0, PreparedAppendOnlyBatch::max_version)
    }

    /// Commit every batch version EXCEPT the highest: pops the last guard,
    /// commits (settles) the earlier guards — advancing the contiguous
    /// watermark to `max_version - 1` — and pushes the last guard back so
    /// [`DeferredBatchWrite::complete`] still publishes the batch maximum
    /// last. The direct insert route calls this before `complete_owned` under
    /// a test seam so a Serializable snapshot can deterministically register
    /// STRICTLY BETWEEN two versions of the batch while the footprint is
    /// already recorded (#2665). No-op for an empty batch.
    pub fn commit_prefix(&mut self) {
        let Some(prepared) = self.prepared.as_mut() else {
            return;
        };
        let guards = &mut prepared.guards;
        let last = guards.pop();
        for guard in guards.drain(..) {
            guard.commit();
        }
        if let Some(last) = last {
            guards.push(last);
        }
    }

    /// After counter and posting maintenance, commit the batch versions then
    /// run best-effort per-key vacuum work inline.
    pub async fn complete(mut self, store: &MvccStore) {
        if let Some(mut prepared) = self.prepared.take() {
            for guard in &mut prepared.guards {
                guard.visibility_started_without_wal();
            }
            store.set_versioned_many_append_only_settle(prepared).await;
        }
    }

    /// Owned-handle completion used by direct writes in owned tasks.
    pub async fn complete_owned(mut self) {
        if let Some(mut prepared) = self.prepared.take() {
            for guard in &mut prepared.guards {
                guard.visibility_started_without_wal();
            }
            self.store
                .set_versioned_many_append_only_settle(prepared)
                .await;
        }
    }
}

impl Drop for DeferredBatchWrite {
    fn drop(&mut self) {
        if let Some(prepared) = &mut self.prepared {
            for guard in &mut prepared.guards {
                guard.visibility_started_without_wal();
            }
            self.store.inner.gate.fence_writes();
        }
    }
}

impl MvccStore {
    /// Finish a guarded write after releasing all writer/barrier guards.
    /// Zero is the internal no-op sentinel, never a reconciliation position.
    /// cancel-safe: yes — only acknowledgement is abandoned.
    #[doc(hidden)]
    pub async fn await_non_tx_ack(&self, version: u64, wait: VisibilityWait) -> VisibilityState {
        self.inner.gate.await_non_tx_ack(version, wait).await
    }

    /// cancel-safe: NO mid-write; only post-known observation is cancel-safe.
    pub async fn set_versioned_with_receipt(
        &self,
        key: RecordKey,
        value: Bytes,
        wait: VisibilityWait,
    ) -> DbResult<WriteOutcome<u64>> {
        let version = self.set_versioned_no_wait(key, value).await?;
        Ok(self.receipt(version, wait).await)
    }

    /// Writes a tombstone, including for an absent key (existing MVCC contract).
    /// cancel-safe: NO mid-write; only post-known observation is cancel-safe.
    pub async fn delete_versioned_with_receipt(
        &self,
        key: RecordKey,
        wait: VisibilityWait,
    ) -> DbResult<WriteOutcome<u64>> {
        let version = self.delete_versioned_no_wait(key).await?;
        Ok(self.receipt(version, wait).await)
    }

    /// cancel-safe: NO mid-write; only post-known observation is cancel-safe.
    pub async fn set_versioned_many_with_receipt(
        &self,
        items: Vec<(RecordKey, Bytes)>,
        wait: VisibilityWait,
    ) -> DbResult<WriteOutcome<u64>> {
        let version = self.set_versioned_many_no_wait(items).await?;
        Ok(self.receipt(version, wait).await)
    }

    /// Same fresh-key contract as set_versioned_many_append_only.
    /// cancel-safe: NO mid-write; only post-known observation is cancel-safe.
    pub async fn set_versioned_many_append_only_with_receipt(
        &self,
        items: Vec<(RecordKey, Bytes)>,
        wait: VisibilityWait,
    ) -> DbResult<WriteOutcome<u64>> {
        let version = self.set_versioned_many_append_only_no_wait(items).await?;
        Ok(self.receipt(version, wait).await)
    }

    /// Guarded callers: immediate observation, never park under writer guards.
    /// cancel-safe: NO mid-write; only post-known observation is cancel-safe.
    pub async fn set_versioned_no_wait_with_receipt(
        &self,
        key: RecordKey,
        value: Bytes,
    ) -> DbResult<WriteOutcome<u64>> {
        self.set_versioned_with_receipt(key, value, VisibilityWait::Bounded { timeout_ms: 0 })
            .await
    }

    /// Guarded callers: immediate observation, never park under writer guards.
    /// cancel-safe: NO mid-write; only post-known observation is cancel-safe.
    pub async fn delete_versioned_no_wait_with_receipt(
        &self,
        key: RecordKey,
    ) -> DbResult<WriteOutcome<u64>> {
        self.delete_versioned_with_receipt(key, VisibilityWait::Bounded { timeout_ms: 0 })
            .await
    }

    /// Guarded callers: immediate observation; empty input has no position.
    /// cancel-safe: NO mid-write; only post-known observation is cancel-safe.
    pub async fn set_versioned_many_no_wait_with_receipt(
        &self,
        items: Vec<(RecordKey, Bytes)>,
    ) -> DbResult<WriteOutcome<u64>> {
        self.set_versioned_many_with_receipt(items, VisibilityWait::Bounded { timeout_ms: 0 })
            .await
    }

    /// Same fresh-key contract as set_versioned_many_append_only.
    /// cancel-safe: NO mid-write; only post-known observation is cancel-safe.
    pub async fn set_versioned_many_append_only_no_wait_with_receipt(
        &self,
        items: Vec<(RecordKey, Bytes)>,
    ) -> DbResult<WriteOutcome<u64>> {
        self.set_versioned_many_append_only_with_receipt(
            items,
            VisibilityWait::Bounded { timeout_ms: 0 },
        )
        .await
    }

    /// Append a set or tombstone without advancing visibility. Both the
    /// history row and commit timestamp are written in one store transaction.
    pub async fn set_versioned_deferred(
        &self,
        key: RecordKey,
        value: Bytes,
    ) -> DbResult<DeferredSingleWrite> {
        self.write_single_deferred(key, value, false).await
    }

    /// Prepare one tombstone without advancing visibility.
    pub async fn delete_versioned_deferred(&self, key: RecordKey) -> DbResult<DeferredSingleWrite> {
        self.write_single_deferred(key, Bytes::new(), true).await
    }

    async fn write_single_deferred(
        &self,
        key: RecordKey,
        value: Bytes,
        removed: bool,
    ) -> DbResult<DeferredSingleWrite> {
        self.ensure_writable()?;
        // Retain prior version for targeted vacuum after publication.
        let old_version = self.current_version(key.as_slice());
        let mut guard = self.inner.gate.assign_next_version_guarded();
        let version = guard.version();
        guard.visibility_started_without_wal();
        self.publish_cell_sync(key.clone(), version, removed);
        let ts_ms = self.now_millis();
        let write_ops = vec![
            KvOp::Set(encode_version_key(&key, version).into(), value.clone()),
            KvOp::Set(
                ts_key(version).into(),
                Bytes::from(ts_ms.to_le_bytes().to_vec()),
            ),
        ];
        if let Err(error) = self.inner.history.transact(write_ops).await {
            self.compensate_deferred_write(guard, &key, version).await;
            return Err(error);
        }
        self.ts_index_insert(ts_ms, version);
        self.inner.overlay.insert(key.clone(), version, value);
        Ok(DeferredSingleWrite {
            store: self.owned_handle(),
            key,
            old_version,
            version,
            guard: Some(guard),
        })
    }

    async fn compensate_deferred_write(&self, guard: VersionGuard, key: &RecordKey, version: u64) {
        let cleanup = vec![
            KvOp::Remove(encode_version_key(key, version).into()),
            KvOp::Remove(ts_key(version).into()),
        ];
        if self.inner.history.transact(cleanup).await.is_err() {
            self.inner.gate.fence_writes();
            log::warn!("deferred-write cleanup failed; store requires reopen");
        } else {
            guard.settle_proven_unwritten();
        }
    }

    /// Same fresh-key contract as `set_versioned_many_append_only`. Splits the
    /// write into PREPARE and a later SETTLE; engine callers install postings
    /// and SSI footprint between those phases.
    pub async fn set_versioned_many_append_only_deferred(
        &self,
        items: Vec<(RecordKey, Bytes)>,
    ) -> DbResult<DeferredBatchWrite> {
        let prepared = self.set_versioned_many_append_only_prepare(items).await?;
        Ok(DeferredBatchWrite {
            prepared: Some(prepared),
            store: self.owned_handle(),
        })
    }

    /// Phase 1+2 of the append-only batch write: bump-first version
    /// assignment, cell publication, the ONE durable history append, the
    /// ts-index maintenance and the overlay dual-write. Guards come back
    /// ARMED — the caller MUST eventually settle them.
    pub(in crate::mvcc_store) async fn set_versioned_many_append_only_prepare(
        &self,
        items: Vec<(RecordKey, Bytes)>,
    ) -> DbResult<PreparedAppendOnlyBatch> {
        if items.is_empty() {
            // Empty batch: nothing to settle, nothing deferred.
            return Ok(PreparedAppendOnlyBatch {
                max_v: 0,
                new_versions: Vec::new(),
                keys: Vec::new(),
                guards: Vec::new(),
            });
        }
        self.ensure_writable()?;
        if items.iter().any(|(_, value)| value.is_empty()) {
            return Err(DbError::Validation("empty value is a tombstone".into()));
        }

        // Phase 1 (bump-first): assign a fresh version per key and update the
        // cell BEFORE the physical log write. No old_versions collection needed
        // — caller guarantees every key is fresh (no prior version to capture).
        let mut max_v = 0u64;
        let mut new_versions: Vec<u64> = Vec::with_capacity(items.len());
        let mut guards: Vec<VersionGuard> = Vec::with_capacity(items.len());
        let ts_ms = self.now_millis();
        let ts_val = Bytes::from(ts_ms.to_le_bytes().to_vec());
        let mut history_ops: Vec<KvOp> = Vec::with_capacity(items.len() * 2);
        for (key, value) in &items {
            let guard = self.inner.gate.assign_next_version_guarded();
            let new_v = guard.version();
            self.publish_cell(key.clone(), new_v).await;
            new_versions.push(new_v);
            guards.push(guard);
            max_v = new_v;
            history_ops.push(KvOp::Set(
                encode_version_key(key, new_v).into(),
                value.clone(),
            ));
            history_ops.push(KvOp::Set(ts_key(new_v).into(), ts_val.clone()));
        }

        if !history_ops.is_empty() {
            if let Err(e) = self.inner.history.transact(history_ops).await {
                // RV-TX-2CB455A7: remove every attempted version+ts key
                // before the guards settle as Aborted.
                self.compensate_failed_write(
                    guards,
                    items.iter().map(|(key, _)| key),
                    &new_versions,
                )
                .await;
                return Err(e);
            }
        }

        // Phase 3: maintain the in-memory ts-index for every version in the batch.
        for &new_v in &new_versions {
            self.ts_index_insert(ts_ms, new_v);
        }

        // P1c: dual-write — populate the overlay.
        for ((key, value), &new_v) in items.iter().zip(new_versions.iter()) {
            self.inner.overlay.insert(key.clone(), new_v, value.clone());
        }

        let keys = items.into_iter().map(|(key, _)| key).collect();
        Ok(PreparedAppendOnlyBatch {
            max_v,
            new_versions,
            keys,
            guards,
        })
    }

    /// Phase 3 of the append-only batch write: mark every version
    /// Materialized (advancing the reader-visible floor from the watermark),
    /// mark each version durable, then vacuum every key. Vacuum with old_v=0:
    /// append-only no-op in the L6 fast path (CurrentOnly + no snapshots), or
    /// scan path (independent of old_v) otherwise.
    pub(in crate::mvcc_store) async fn set_versioned_many_append_only_settle(
        &self,
        prepared: PreparedAppendOnlyBatch,
    ) {
        let PreparedAppendOnlyBatch {
            new_versions,
            keys,
            guards,
            ..
        } = prepared;
        for guard in guards {
            guard.commit();
        }
        // P1d-1: mark each version durable.
        for &v in &new_versions {
            self.inner.gate.mark_durable(v);
        }
        for key in &keys {
            if self.vacuum_key(key, 0).await.is_err() {
                self.inner.vacuum_needs_scan.store(true, Ordering::Release);
            }
        }
    }

    /// cancel-safe: yes — write and vacuum have already completed.
    async fn receipt(&self, version: u64, wait: VisibilityWait) -> WriteOutcome<u64> {
        WriteOutcome {
            value: version,
            commit_version: (version != 0).then_some(version),
            visibility: self.inner.gate.await_non_tx_ack(version, wait).await,
        }
    }

    pub(in crate::mvcc_store) async fn strict_ack(&self, version: u64) -> DbResult<()> {
        self.receipt(version, VisibilityWait::Strict)
            .await
            .into_strict_value()
            .map(|_| ())
    }
}
