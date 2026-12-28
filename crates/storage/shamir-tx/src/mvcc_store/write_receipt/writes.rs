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

/// Engine-side handle on a prepared-but-not-yet-visible append-only batch
/// (`MvccStore::set_versioned_many_append_only_deferred`). The engine lands
/// its counter / index postings and its SSI predicate footprint, then calls
/// [`DeferredBatchWrite::complete`] to publish the versions — ordering the
/// footprint no later than the versions and keeping the snapshot watermark
/// below the batch maximum until the postings exist (#2665).
///
/// Dropping the token without `complete` aborts the armed guards; the
/// physical history entries stay present (matching the legacy failure
/// semantics where written rows remain resolvable). The producing paths are
/// documented cancel-unsafe, and no caller drops the token intentionally.
#[doc(hidden)]
pub struct DeferredBatchWrite {
    prepared: PreparedAppendOnlyBatch,
}

impl DeferredBatchWrite {
    /// The maximum MVCC version assigned across the batch. Assigned at
    /// prepare time; READER VISIBILITY follows `complete`.
    pub fn max_version(&self) -> u64 {
        self.prepared.max_version()
    }

    /// Commit every batch version EXCEPT the highest: pops the last guard,
    /// commits (settles) the earlier guards — advancing the contiguous
    /// watermark to `max_version - 1` — and pushes the last guard back so
    /// [`DeferredBatchWrite::complete`] still publishes the batch maximum
    /// last. The direct insert route calls this before `complete` under a
    /// test seam so a Serializable snapshot can deterministically register
    /// STRICTLY BETWEEN two versions of the batch while the footprint is
    /// already recorded (#2665). No-op for an empty batch.
    pub fn commit_prefix(&mut self) {
        let guards = &mut self.prepared.guards;
        let last = guards.pop();
        for guard in guards.drain(..) {
            guard.commit();
        }
        if let Some(last) = last {
            guards.push(last);
        }
    }

    /// Mark every version Materialized (advancing the reader-visible floor
    /// from the completion watermark), mark each version durable and vacuum
    /// each key. Consumes the token.
    pub async fn complete(self, store: &MvccStore) {
        store
            .set_versioned_many_append_only_settle(self.prepared)
            .await;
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

    /// Same fresh-key contract as `set_versioned_many_append_only`. Splits the
    /// write into PREPARE (durable history append + cell / ts-index / overlay
    /// population; version guards stay ARMED) and a later SETTLE issued by
    /// [`DeferredBatchWrite::complete`]. The engine parks between the phases
    /// while its sorted-index postings and its SSI predicate footprint land,
    /// so the footprint is visible no later than the versions and no snapshot
    /// can open at the batch maximum before the postings exist (#2665).
    /// cancel-safe: NO mid-write, and NOT between prepare and complete —
    /// dropping the token aborts guards whose data is already durable.
    pub async fn set_versioned_many_append_only_deferred(
        &self,
        items: Vec<(RecordKey, Bytes)>,
    ) -> DbResult<DeferredBatchWrite> {
        let prepared = self.set_versioned_many_append_only_prepare(items).await?;
        Ok(DeferredBatchWrite { prepared })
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
