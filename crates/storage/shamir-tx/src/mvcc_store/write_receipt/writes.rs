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

/// An append-only batch between PREPARE and SETTLE: its versions are assigned,
/// its rows are on their way into the history log or already there, and every
/// version's guard is still ARMED, so none is visible (the contiguous
/// completion watermark sits below the batch). Never empty.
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

    /// From here a dropped guard asks for a reopen instead of an abort.
    fn fail_closed(&mut self) {
        for guard in &mut self.guards {
            guard.visibility_started_without_wal();
        }
    }
}

/// Engine-side handle on a prepared-but-not-yet-visible append-only batch.
/// The engine installs counter, index postings and SSI footprint, then calls
/// [`complete`](Self::complete), also when a posting failed.
///
/// Dropped before that, it fences the repository: rows may be durable and
/// their postings partial, and only a reopen can tell. An empty batch holds no
/// version, so its drop is harmless.
#[doc(hidden)]
#[must_use = "complete the deferred write after its postings and footprint are installed"]
pub struct DeferredBatchWrite {
    /// `None` for an empty batch and after completion.
    prepared: Option<PreparedAppendOnlyBatch>,
    store: MvccStore,
}

impl DeferredBatchWrite {
    /// The maximum MVCC version assigned across the batch, `0` when it is
    /// empty. Assigned at prepare time; READER VISIBILITY follows `complete`.
    pub fn max_version(&self) -> u64 {
        self.prepared
            .as_ref()
            .map_or(0, PreparedAppendOnlyBatch::max_version)
    }

    /// Commit every batch version EXCEPT the highest: pops the last guard,
    /// commits (settles) the earlier guards — advancing the contiguous
    /// watermark to `max_version - 1` — and pushes the last guard back so
    /// [`complete`](Self::complete) still publishes the batch maximum last.
    /// The batch insert calls this under a test seam so a Serializable
    /// snapshot can deterministically register STRICTLY BETWEEN two versions
    /// of the batch while the footprint is already recorded (#2665).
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

    /// Publish the batch, then vacuum its keys (best effort).
    pub async fn complete(mut self) {
        if let Some(prepared) = self.prepared.take() {
            self.store
                .set_versioned_many_append_only_settle(prepared)
                .await;
        }
    }
}

impl Drop for DeferredBatchWrite {
    fn drop(&mut self) {
        if let Some(prepared) = &mut self.prepared {
            prepared.fail_closed();
            self.store.inner.gate.fence_writes();
        }
    }
}

/// [`DeferredBatchWrite`] for one `set` or `delete` of a key that may have
/// older versions. The same drop rule holds.
#[doc(hidden)]
#[must_use = "complete the deferred write after its postings and footprint are installed"]
pub struct DeferredSingleWrite {
    store: MvccStore,
    key: RecordKey,
    /// What the targeted vacuum removes after publication.
    old_version: u64,
    version: u64,
    /// Fail-closed from the start; `None` after completion.
    guard: Option<VersionGuard>,
}

impl DeferredSingleWrite {
    /// Version assigned during prepare; it remains reader-invisible until
    /// [`Self::complete`] commits the guard.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Publish the version, then vacuum the one it replaced (best effort).
    pub async fn complete(mut self) {
        let Some(guard) = self.guard.take() else {
            return;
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
    }
}

impl Drop for DeferredSingleWrite {
    fn drop(&mut self) {
        if self.guard.is_some() {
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

    /// Write `value` for `key` without publishing its version. The caller holds
    /// the row: no other writer of `key` runs until the write is complete.
    ///
    /// cancel-safe: NO — dropped while the append is awaited, it fences the
    /// repository: the storage queues the append before it answers, so the row
    /// may become durable all the same. Run it in a future that is driven to
    /// its end.
    #[doc(hidden)]
    pub async fn set_versioned_deferred(
        &self,
        key: RecordKey,
        value: Bytes,
    ) -> DbResult<DeferredSingleWrite> {
        if value.is_empty() {
            return Err(DbError::Validation("empty value is a tombstone".into()));
        }
        self.write_single_deferred(key, value).await
    }

    /// Write a tombstone for `key` without publishing its version. The caller
    /// holds the row, as for a set.
    /// cancel-safe: NO, as [`Self::set_versioned_deferred`].
    #[doc(hidden)]
    pub async fn delete_versioned_deferred(&self, key: RecordKey) -> DbResult<DeferredSingleWrite> {
        self.write_single_deferred(key, Bytes::new()).await
    }

    /// Same steps as `set_versioned_inner` up to the publication. An empty
    /// `value` is a tombstone.
    async fn write_single_deferred(
        &self,
        key: RecordKey,
        value: Bytes,
    ) -> DbResult<DeferredSingleWrite> {
        self.ensure_writable()?;
        let old_version = self.current_version(key.as_slice());
        let mut guard = self.inner.gate.assign_next_version_guarded();
        guard.visibility_started_without_wal();
        let version = guard.version();
        let replaced = self.publish_cell_sync(key.clone(), version, value.is_empty());
        let ts_ms = self.now_millis();
        let write_ops = vec![
            KvOp::Set(encode_version_key(&key, version).into(), value.clone()),
            KvOp::Set(
                ts_key(version).into(),
                Bytes::from(ts_ms.to_le_bytes().to_vec()),
            ),
        ];
        // Built before the append: its drop rule covers the await below.
        let mut deferred = DeferredSingleWrite {
            store: self.owned_handle(),
            key,
            old_version,
            version,
            guard: Some(guard),
        };
        if let Err(error) = self.inner.history.transact(write_ops).await {
            if let Some(guard) = deferred.guard.take() {
                let absent = self
                    .compensate_failed_write(
                        vec![guard],
                        std::iter::once(&deferred.key),
                        &[version],
                    )
                    .await;
                if absent {
                    self.take_back_cell(deferred.key.clone(), version, replaced);
                }
            }
            return Err(error);
        }
        self.ts_index_insert(ts_ms, version);
        self.inner
            .overlay
            .insert(deferred.key.clone(), version, value);
        Ok(deferred)
    }

    /// Same fresh-key contract as `set_versioned_many_append_only`. Splits the
    /// write into PREPARE and a later SETTLE; engine callers install postings
    /// and SSI footprint between those phases.
    ///
    /// cancel-safe: NO, as [`Self::set_versioned_deferred`].
    #[doc(hidden)]
    pub async fn set_versioned_many_append_only_deferred(
        &self,
        items: Vec<(RecordKey, Bytes)>,
    ) -> DbResult<DeferredBatchWrite> {
        // The guards go into the handle before the append is awaited, so its
        // drop rule covers that await.
        let mut deferred = DeferredBatchWrite {
            prepared: None,
            store: self.owned_handle(),
        };
        let prepared = self
            .set_versioned_many_append_only_prepare(items, &mut deferred.prepared)
            .await;
        if let Err(error) = prepared {
            if let Some(mut failed) = deferred.prepared.take() {
                failed.fail_closed();
                self.compensate_failed_batch(failed).await;
            }
            return Err(error);
        }
        Ok(deferred)
    }

    /// [`compensate_failed_write`](Self::compensate_failed_write) for a batch
    /// whose append failed.
    pub(in crate::mvcc_store) async fn compensate_failed_batch(
        &self,
        failed: PreparedAppendOnlyBatch,
    ) {
        self.compensate_failed_write(failed.guards, &failed.keys, &failed.new_versions)
            .await;
    }

    /// Phase 1+2 of the append-only batch write: bump-first version
    /// assignment, cell publication, the ONE durable history append, the
    /// ts-index maintenance and the overlay dual-write.
    ///
    /// The batch stands in `slot` before the append is awaited: the owner of
    /// the slot decides what a drop during that await means. After an error a
    /// filled slot still needs [`Self::compensate_failed_batch`]; after success
    /// its guards are ARMED and the owner settles them. Empty `items` leave
    /// the slot empty.
    pub(in crate::mvcc_store) async fn set_versioned_many_append_only_prepare(
        &self,
        items: Vec<(RecordKey, Bytes)>,
        slot: &mut Option<PreparedAppendOnlyBatch>,
    ) -> DbResult<()> {
        if items.is_empty() {
            return Ok(());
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
        let mut keys: Vec<RecordKey> = Vec::with_capacity(items.len());
        let mut guards: Vec<VersionGuard> = Vec::with_capacity(items.len());
        let ts_ms = self.now_millis();
        let ts_val = Bytes::from(ts_ms.to_le_bytes().to_vec());
        let mut history_ops: Vec<KvOp> = Vec::with_capacity(items.len() * 2);
        for (key, value) in &items {
            let guard = self.inner.gate.assign_next_version_guarded();
            let new_v = guard.version();
            self.publish_cell(key.clone(), new_v).await;
            new_versions.push(new_v);
            keys.push(key.clone());
            guards.push(guard);
            max_v = new_v;
            history_ops.push(KvOp::Set(
                encode_version_key(key, new_v).into(),
                value.clone(),
            ));
            history_ops.push(KvOp::Set(ts_key(new_v).into(), ts_val.clone()));
        }
        let prepared = slot.insert(PreparedAppendOnlyBatch {
            max_v,
            new_versions,
            keys,
            guards,
        });

        // On an error the owner of the slot removes every attempted version+ts
        // key before the guards settle as Aborted (RV-TX-2CB455A7).
        self.inner.history.transact(history_ops).await?;

        // Phase 3: maintain the in-memory ts-index for every version in the batch.
        for &new_v in &prepared.new_versions {
            self.ts_index_insert(ts_ms, new_v);
        }

        // P1c: dual-write — populate the overlay.
        for ((key, value), &new_v) in items.into_iter().zip(&prepared.new_versions) {
            self.inner.overlay.insert(key, new_v, value);
        }
        Ok(())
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
