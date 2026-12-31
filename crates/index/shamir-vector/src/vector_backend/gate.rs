//! Writer admission gate for compaction cutover (RV-INDEX-9F62C8DF).
//!
//! Every online mutation takes a [`WriteLease`] BEFORE touching the live
//! adapter and holds it across BOTH the primary write and the compaction
//! mirror. The coordinator seals the gate and waits on `drained` before
//! re-publishing a slot, so a publication never invalidates an in-flight
//! write and a failed mirror can never strand a completed primary write on
//! an unpublishable target.

use crate::vector_backend::slot::AdapterSlot;
use crate::vector_backend::target::CompactionTarget;
use shamir_collections::TFxSet;
use shamir_types::types::common::THasher;
use shamir_types::types::record_id::RecordId;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::Notify;

/// Per-slot admission control. One gate per published [`AdapterSlot`].
pub(crate) struct WriteGate {
    writers: AtomicUsize,
    sealed: AtomicBool,
    drained: Notify,
}

impl WriteGate {
    pub(crate) fn fresh() -> Self {
        Self {
            writers: AtomicUsize::new(0),
            sealed: AtomicBool::new(false),
            drained: Notify::new(),
        }
    }

    /// Admit one writer. Both sides are SeqCst so the coordinator's seal
    /// store and the writer's fetch_add are totally ordered: after a seal a
    /// writer either holds a lease the coordinator will wait for, or
    /// observes `sealed` and parks on `published`.
    pub(crate) fn admit(&self) -> bool {
        self.writers.fetch_add(1, Ordering::SeqCst);
        !self.sealed.load(Ordering::SeqCst)
    }

    /// Exit a sealed gate without a lease (failed admission). Deliberately
    /// the SAME code path as [`Self::release`] (F2): any decrement that can
    /// take the count to 0 while sealed must notify `drained`, or a
    /// rejected entrant aborting after an admitted writer released would
    /// strand the coordinator's drain forever.
    pub(crate) fn abort_admission(&self) {
        self.release();
    }

    /// Release one lease (or a failed admission — same path); the last
    /// writer out of a sealed gate wakes the coordinator's drain.
    pub(crate) fn release(&self) {
        if self.writers.fetch_sub(1, Ordering::SeqCst) == 1 && self.sealed.load(Ordering::SeqCst) {
            self.drained.notify_one();
        }
    }

    pub(crate) fn seal(&self) {
        self.sealed.store(true, Ordering::SeqCst);
    }

    pub(crate) fn writer_count(&self) -> usize {
        self.writers.load(Ordering::SeqCst)
    }

    /// Wait until every admitted lease is released. Register-before-check
    /// (`enable`) so a `notify_one` that lands between the count check and
    /// the await can never be lost.
    pub(crate) async fn wait_drained(&self) {
        loop {
            if self.writer_count() == 0 {
                return;
            }
            let notified = self.drained.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.writer_count() == 0 {
                return;
            }
            notified.await;
        }
    }
}

/// RAII mutation lease. Covers primary + mirror; the RID claims released on
/// drop guard the same-RID ordering rule.
///
/// F3: a lease is either explicitly [`Self::finish`]ed at its single
/// terminal point (primary ok + mirror done) or it is UNFINISHED. An
/// unfinished lease dropped on cancellation or unwind invalidates the
/// generation BEFORE unregistering: `Drop` fails the slot's target first,
/// then releases claims + writer count. Ordering: `fail`'s Release store
/// happens-before the `release` decrement (same thread, SeqCst);
/// `wait_drained` returns only after that decrement and the coordinator's
/// `failed()` check uses Acquire, so the failure is always visible.
/// A primary-error `?` return therefore intentionally leaves the lease
/// unfinished — the Drop is the invalidation. A write to an idle slot (no
/// target) needs no invalidation: Drop with no target just releases.
pub(crate) struct WriteLease {
    pub(crate) slot: Arc<AdapterSlot>,
    pub(crate) claims: Vec<RecordId>,
    pub(super) finished: bool,
}
impl WriteLease {
    pub(crate) fn slot(&self) -> &AdapterSlot {
        &self.slot
    }

    pub(crate) fn target(&self) -> Option<&Arc<CompactionTarget>> {
        self.slot.target.as_ref()
    }

    /// Mark the lease as cleanly completed at its single terminal point.
    /// After this, Drop releases without invalidating the generation.
    pub(crate) fn finish(&mut self) {
        self.finished = true;
    }

    /// Nonblocking same-RID claim spanning primary + mirror. `false` = a
    /// concurrent writer already holds this RID inside the generation —
    /// ordering ambiguity, the caller must fail the target.
    pub(crate) fn claim_rid(&mut self, rid: RecordId) -> bool {
        let Some(target) = &self.slot.target else {
            return true; // idle slot: nothing to claim
        };
        if target.claim(rid) {
            self.claims.push(rid);
            true
        } else {
            false
        }
    }

    /// Batch variant: claims each distinct rid once; duplicates inside one
    /// batch are ordered by the batch itself and safe to mirror in order.
    /// `false` on a cross-writer collision.
    pub(crate) fn claim_rids(&mut self, rids: impl IntoIterator<Item = RecordId>) -> bool {
        let mut seen: TFxSet<RecordId> = TFxSet::with_hasher(THasher::default());
        for rid in rids {
            if !seen.insert(rid) {
                continue;
            }
            if !self.claim_rid(rid) {
                return false;
            }
        }
        true
    }
}

impl Drop for WriteLease {
    fn drop(&mut self) {
        // F3: invalidate FIRST (Release store below is ordered before the
        // count release), so the coordinator's post-drain `failed()` check
        // (Acquire) always sees an unfinished lease's invalidation.
        if !self.finished {
            if let Some(target) = &self.slot.target {
                target.fail("mutation lease dropped unfinished (cancelled or unwound)".into());
            }
        }
        if let Some(target) = &self.slot.target {
            for rid in &self.claims {
                target.release(*rid);
            }
        }
        self.slot.gate.release();
    }
}

/// Version state belongs to the backend, not the replaceable graph. Only the
/// synchronous slot transition is ordered; graph workers never inherit it.
pub(crate) mod row_order {
    use super::{CompactionTarget, RecordId, THasher};
    use crate::admission::split_admissible;
    use crate::vector_backend::maintenance::ve;
    use crate::VectorBackend;
    use shamir_index_core::backend::{IndexError, VectorPins};
    use smallvec::SmallVec;
    use std::sync::Arc;

    #[derive(Default)]
    struct Watermark {
        version: u64,
        pending: usize,
    }

    type Rows = scc::HashMap<RecordId, Watermark, THasher>;
    pub(crate) struct RowOrderMap {
        rows: Arc<Rows>,
    }

    pub(crate) struct RowPins {
        rows: Arc<Rows>,
        ids: SmallVec<[RecordId; 1]>,
    }

    fn authorized(rows: &Arc<Rows>, rid: RecordId) -> bool {
        VectorPins::permits::<RowPins>(|pins| {
            Arc::ptr_eq(rows, &pins.rows) && pins.ids.binary_search(&rid).is_ok()
        })
    }

    impl Drop for RowPins {
        fn drop(&mut self) {
            for id in &self.ids {
                if let Some(mut entry) = self.rows.get_sync(id) {
                    let state = entry.get_mut();
                    state.pending -= 1;
                    // Registration and final removal serialize on this same
                    // entry. No scan, expiry, or gap between check and erase.
                    if state.pending == 0 {
                        let _ = entry.remove_entry();
                    }
                }
            }
        }
    }

    struct Mutation {
        rows: Arc<Rows>,
        version: u64,
        mirror: Option<Arc<Claims>>,
    }

    // Only armed generations need to remember which primary slots won.
    // Release claims before the enclosing lease releases its writer count.
    struct Claims {
        target: Arc<CompactionTarget>,
        ids: scc::HashMap<RecordId, (), THasher>,
    }

    impl Drop for Claims {
        fn drop(&mut self) {
            self.ids.iter_sync(|rid, _| {
                self.target.release(*rid);
                true
            });
        }
    }

    tokio::task_local! { static CURRENT: Mutation; }

    /// Called WITH the HNSW RID entry held, before allocating an internal.
    pub(crate) fn accept(rid: RecordId) -> bool {
        transition(rid, || ())
    }

    /// A reserved channel permit makes enqueue synchronous and FIFO. Never
    /// wait for capacity under the watermark entry.
    pub(crate) fn enqueue(rid: RecordId, send: impl FnOnce()) {
        transition(rid, send);
    }

    fn transition(rid: RecordId, apply: impl FnOnce()) -> bool {
        let mut apply = Some(apply);
        CURRENT
            .try_with(|m| {
                // A graph-only caller cannot borrow a later reservation for this RID.
                if !authorized(&m.rows, rid) {
                    return false;
                }
                let Some(mut entry) = m.rows.get_sync(&rid) else {
                    return false;
                };
                let state = entry.get_mut();
                if state.pending == 0 || state.version > m.version {
                    return false;
                }
                state.version = m.version;
                if let Some(claims) = &m.mirror {
                    if !claims.ids.contains_sync(&rid) {
                        if claims.target.claim(rid) {
                            let _ = claims.ids.insert_sync(rid, ());
                        } else {
                            claims.target.fail(
                                "overlapping mutation to the same RID inside one generation".into(),
                            );
                        }
                    }
                }
                if let Some(f) = apply.take() {
                    f();
                }
                true
            })
            .unwrap_or_else(|_| {
                if let Some(f) = apply {
                    f();
                }
                true
            })
    }

    impl RowOrderMap {
        pub(crate) fn new() -> Self {
            Self {
                rows: Arc::new(Rows::with_hasher(THasher::default())),
            }
        }

        // Called under engine row ownership, not at first graph poll. Count
        // occurrences symmetrically, including delete + reinsert in one batch.
        pub(crate) fn pin(&self, vecs: &[(RecordId, Vec<f32>)], deleted: &[RecordId]) -> RowPins {
            let mut pins = RowPins {
                rows: self.rows.clone(),
                ids: SmallVec::with_capacity(vecs.len() + deleted.len()),
            };
            for id in vecs.iter().map(|v| v.0).chain(deleted.iter().copied()) {
                self.rows.entry_sync(id).or_default().get_mut().pending += 1;
                pins.ids.push(id);
            }
            pins.ids.sort_unstable();
            pins
        }

        #[cfg(test)]
        pub(crate) fn tracked(&self, rid: RecordId) -> bool {
            self.rows.contains_sync(&rid)
        }

        fn mutation(&self, version: u64, target: Option<&Arc<CompactionTarget>>) -> Mutation {
            Mutation {
                rows: self.rows.clone(),
                version,
                mirror: target.map(|target| {
                    Arc::new(Claims {
                        target: target.clone(),
                        ids: scc::HashMap::with_hasher(THasher::default()),
                    })
                }),
            }
        }

        pub(crate) async fn direct(
            &self,
            backend: &VectorBackend,
            rid: RecordId,
            vector: Option<Vec<f32>>,
            version: u64,
        ) -> Result<(), IndexError> {
            if !authorized(&self.rows, rid) {
                return Ok(());
            }
            let mut lease = backend.enter_write().await;
            let mutation = self.mutation(version, lease.target());
            let mirror = mutation.mirror.clone();
            let adapter = &lease.slot().adapter;
            CURRENT
                .scope(mutation, async {
                    match &vector {
                        Some(v) => adapter.upsert(rid, v).await,
                        None => adapter.delete(rid).await,
                    }
                })
                .await
                .map_err(ve)?;
            #[cfg(test)]
            backend.fire_after_primary_hook().await;
            if let Some(claims) = mirror {
                if claims.ids.contains_sync(&rid) {
                    match vector {
                        Some(v) => claims.target.mirror_upsert(rid, &v).await,
                        None => mirror_delete(&claims.target, rid).await,
                    }
                }
            }
            lease.finish();
            Ok(())
        }

        pub(crate) async fn apply_versioned_batch(
            &self,
            backend: &VectorBackend,
            vecs: &[(RecordId, Vec<f32>)],
            deleted: &[RecordId],
            version: u64,
        ) -> Result<(), IndexError> {
            if !VectorPins::permits::<RowPins>(|_| true) {
                return Ok(());
            }
            // Reject mixed batches before even the first authorized mutation.
            if vecs
                .iter()
                .map(|v| v.0)
                .chain(deleted.iter().copied())
                .any(|id| !authorized(&self.rows, id))
            {
                return Err(IndexError::Backend(
                    "batch outside vector reservation".into(),
                ));
            }
            let mut lease = backend.enter_write().await;
            let mutation = self.mutation(version, lease.target());
            let mirror = mutation.mirror.clone();
            let adapter = &lease.slot().adapter;
            let (mut vecs, refused) = split_admissible(vecs, adapter.dim());
            CURRENT
                .scope(mutation, async {
                    for &rid in deleted.iter().chain(&refused) {
                        adapter.delete(rid).await?;
                    }
                    adapter.apply_committed_vectors(&vecs).await
                })
                .await
                .map_err(ve)?;
            if let Some(claims) = mirror {
                for &rid in deleted.iter().chain(&refused) {
                    if claims.ids.contains_sync(&rid) {
                        mirror_delete(&claims.target, rid).await;
                    }
                }
                vecs.retain(|(rid, _)| claims.ids.contains_sync(rid));
                if !vecs.is_empty() {
                    claims.target.mirror_committed(&vecs).await;
                }
            }
            lease.finish();
            Ok(())
        }
    }

    async fn mirror_delete(target: &CompactionTarget, rid: RecordId) {
        if let Some(hnsw) = target.adapter.as_hnsw_adapter() {
            if let Some(deleted) = &hnsw.state.compaction_deleted_rids {
                let _ = deleted.insert_sync(rid, ());
            }
        }
        target.mirror_delete(rid).await;
    }
}
