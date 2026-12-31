#[cfg(any(test, feature = "test-util"))]
use crate::write::write_helpers::stored_forms;
use bytes::Bytes;
use futures::StreamExt;
#[cfg(any(test, feature = "test-util"))]
use shamir_collections::TFxSet;
use shamir_engine_repo::RepoWritePermit;
use shamir_index::backend::IndexBackend;
use shamir_index::kind::IndexKind;
use shamir_index::state::IndexState;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::RecordKey;
use shamir_tx::VectorPromoteTicket;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use std::sync::Arc;

#[cfg(any(test, feature = "test-util"))]
use crate::support::guards::owned_write::OwnedWrite;
#[cfg(any(test, feature = "test-util"))]
use crate::support::test_seams::write_barrier_hooks::{
    fire_post_barrier_pre_write_test_hook, fire_ssi_post_postings_pre_last_commit_test_hook,
    fire_ssi_pre_completion_test_hook,
};
use crate::table_manager::TableManager;
#[cfg(any(test, feature = "test-util"))]
use crate::TEST_READ_ONE_TX_BYTES_FAILURE;
#[cfg(any(test, feature = "test-util"))]
use shamir_index::base_index::index_definition::IndexDefinition;
use shamir_index::base_index::write_barrier_flags::REGULAR_INDEX_CREATE;
use shamir_tunables::store_defaults::FULL_SCAN_BATCH;
#[cfg(any(test, feature = "test-util"))]
use shamir_tx::DeferredBatchWrite;

impl TableManager {
    pub(crate) fn ensure_repo_readable(&self) -> DbResult<()> {
        if self.changefeed.as_ref().is_some_and(|changefeed| {
            changefeed.gate.receipt_native_visibility_enabled() && changefeed.gate.requires_reopen()
        }) {
            return Err(DbError::RepoRequiresReopen(self.name().to_string()));
        }
        Ok(())
    }
}

impl TableManager {
    // ---- index2 event hooks (used by crud + replication) ----

    /// Preserve storage errors while surfacing backend failures as internal errors.
    fn io_err(e: shamir_index::IndexError) -> DbError {
        e.into()
    }

    /// The row lock orders same-RID appends with commit deltas (fresh IDs
    /// have no predecessor). Planning mutates the vector graph, so append
    /// first. Do not wait for a parked promote: version admission fences it.
    async fn direct_delta(
        &self,
        backend: &Arc<dyn IndexBackend>,
        rid: RecordId,
        before: Option<&InnerValue>,
        after: Option<&InnerValue>,
        fresh: bool,
        version: u64,
    ) -> DbResult<Option<(u64, VectorPromoteTicket)>> {
        if version == 0 || !matches!(backend.descriptor().kind, IndexKind::Vector(_)) {
            return Ok(None);
        }
        if self.index2_registry.state_of(backend.descriptor().id).await != Some(IndexState::Ready) {
            return Ok(None);
        }
        let vector = after.and_then(|row| backend.vector_of(row));
        // A missing row at a caller-supplied RID can follow a delete. Keep
        // its tombstone even if the replacement has no embedding.
        if (fresh && vector.is_none()) || before.is_some_and(|old| backend.vector_of(old) == vector)
        {
            return Ok(None);
        }
        match vector {
            Some(vector) => {
                shamir_index::append_ticket(
                    backend.clone(),
                    &self.info_store,
                    &[(rid, vector)],
                    &[],
                )
                .await
            }
            None => {
                shamir_index::append_ticket(backend.clone(), &self.info_store, &[], &[rid]).await
            }
        }
        .map_err(Self::io_err)
    }

    #[cfg(test)]
    pub(crate) async fn index2_on_insert(&self, rid: &RecordId, rec: &InnerValue) -> DbResult<()> {
        self.index2_on_insert_versioned(rid, rec, 0, false).await
    }

    pub(crate) async fn index2_on_insert_versioned(
        &self,
        rid: &RecordId,
        rec: &InnerValue,
        version: u64,
        fresh: bool,
    ) -> DbResult<()> {
        let backends = self.index2_registry.all_backends().await;
        self.index2_on_insert_with_backends(&backends, rid, rec, version, fresh)
            .await
    }

    /// Reuse the registry snapshot across all records in a batch.
    async fn index2_on_insert_with_backends(
        &self,
        backends: &[Arc<dyn IndexBackend>],
        rid: &RecordId,
        rec: &InnerValue,
        version: u64,
        fresh: bool,
    ) -> DbResult<()> {
        for backend in backends {
            let delta = self
                .direct_delta(backend, *rid, None, Some(rec), fresh, version)
                .await?;
            // The planner needs its own scope even without a logged projection.
            let pin = backend.pin_vector_rows(&[], &[*rid]);
            let plan = backend.plan_insert_versioned(*rid, rec, version);
            let ops = if let Some(pin) = &pin {
                pin.scope(plan).await
            } else {
                plan.await
            }
            .map_err(Self::io_err)?;
            shamir_index::apply_index_ops(&ops, &self.info_store, backend.as_ref())
                .await
                .map_err(Self::io_err)?;
            if let Some((idx, _turn)) = delta {
                backend.mark_delta_applied(idx);
                backend.trigger_snapshot_check(&self.info_store);
            }
        }
        Ok(())
    }

    pub(crate) async fn index2_on_update_versioned(
        &self,
        rid: &RecordId,
        old: &InnerValue,
        new: &InnerValue,
        version: u64,
    ) -> DbResult<()> {
        for backend in self.index2_registry.all_backends().await {
            let delta = self
                .direct_delta(&backend, *rid, Some(old), Some(new), false, version)
                .await?;
            // The planner needs its own scope even without a logged projection.
            let pin = backend.pin_vector_rows(&[], &[*rid]);
            let plan = backend.plan_update_versioned(*rid, old, new, version);
            let ops = if let Some(pin) = &pin {
                pin.scope(plan).await
            } else {
                plan.await
            }
            .map_err(Self::io_err)?;
            shamir_index::apply_index_ops(&ops, &self.info_store, backend.as_ref())
                .await
                .map_err(Self::io_err)?;
            if let Some((idx, _turn)) = delta {
                backend.mark_delta_applied(idx);
                backend.trigger_snapshot_check(&self.info_store);
            }
        }
        Ok(())
    }

    pub(crate) async fn index2_on_delete_versioned(
        &self,
        rid: &RecordId,
        rec: &InnerValue,
        version: u64,
    ) -> DbResult<()> {
        for backend in self.index2_registry.all_backends().await {
            let delta = self
                .direct_delta(&backend, *rid, Some(rec), None, false, version)
                .await?;
            // The planner needs its own scope even without a logged projection.
            let pin = backend.pin_vector_rows(&[], &[*rid]);
            let plan = backend.plan_delete_versioned(*rid, rec, version);
            let ops = if let Some(pin) = &pin {
                pin.scope(plan).await
            } else {
                plan.await
            }
            .map_err(Self::io_err)?;
            shamir_index::apply_index_ops(&ops, &self.info_store, backend.as_ref())
                .await
                .map_err(Self::io_err)?;
            if let Some((idx, _turn)) = delta {
                backend.mark_delta_applied(idx);
                backend.trigger_snapshot_check(&self.info_store);
            }
        }
        Ok(())
    }

    // ---- public CRUD surface ----
    // MVCC primitives must not wait inside validate -> write -> index updates:
    // lower post-WAL orphan posting replay needs our writer drain/UWL barrier.
    // Acknowledge only at the end, after explicitly releasing both branches.

    /// Insert a row; returns once its version, index postings included, is
    /// visible.
    ///
    /// Not each `Err` says that nothing was written. A posting that fails leaves
    /// the row visible, and `repair()` completes it.
    /// `WriteCommittedVisibilityPending`: the row is written and not visible
    /// yet. `RepoRequiresReopen` can say that the outcome is unknown: the
    /// storage refused the row and then its removal. Whether it is there shows
    /// once the repository is reopened; read before you repeat an insert, which
    /// would write a second row under another id. Until then each direct write
    /// of the repository is refused with the same error.
    ///
    /// cancel-safe: yes — a caller that goes away leaves either no write or a
    /// whole one, see `insert_unacknowledged`. A crash of the process
    /// is not covered: there is no WAL entry, and `repair()` completes the
    /// postings of a row it left behind. All of this holds for `set` and
    /// `delete` as well.
    pub async fn insert(&self, value: &InnerValue) -> DbResult<RecordId> {
        let (id, _version) = self.insert_returning_version(value).await?;
        Ok(id)
    }

    /// Batched insert of N records. Validates unique indexes first
    /// for all values, then issues one batched `Table::insert_many`
    /// (which dispatches to `Store::insert_many` — on nebari / persy /
    /// redb that's a single transaction = one fsync for the data
    /// store). Counter increments by N once; index updates still
    /// loop per-record (a follow-up sprint can batch the index
    /// writes through `info_store.set_many`).
    ///
    /// Atomicity matches `Store::insert_many` for the chosen backend
    /// (transactional all-or-nothing on nebari / persy / redb;
    /// per-record on backends using the default loop impl).
    ///
    /// A posting that fails after the data write leaves the rows visible
    /// with partial postings and returns the error, as for one row; a
    /// cancelled caller does not stop the batch. Unlike a transaction the
    /// batch is not atomic: its versions settle one by one, so a snapshot
    /// can show a prefix of its rows.
    #[cfg(any(test, feature = "test-util"))]
    pub async fn insert_many(&self, values: &[InnerValue]) -> DbResult<Vec<RecordId>> {
        let (ids, _version) = self.insert_many_returning_version(values).await?;
        Ok(ids)
    }

    /// Like [`insert_many`](Self::insert_many) but also returns the
    /// maximum MVCC version assigned across the batch (for changefeed
    /// version alignment). Returns `0` when no `MvccStore` is attached
    /// or the batch is empty.
    ///
    /// cancel-safe: yes, as `insert_unacknowledged`: validation leaves
    /// nothing behind, everything from the data write on runs to its end.
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) async fn insert_many_unacknowledged(
        &self,
        values: &[InnerValue],
    ) -> DbResult<(Vec<RecordId>, u64)> {
        let stored = stored_forms(values)?;
        let values: &[InnerValue] = &stored;
        if values.is_empty() {
            return Ok((Vec::new(), 0));
        }
        self.store_new_names().await?;

        // #534 finding 1: hold the barrier across validate→write→index while an
        // index2 create_index_v2 backfill is in flight (also across the whole
        // batch's unique validation + posting writes when a unique index
        // exists, matching the single-row path's atomicity). Without an index2
        // create in flight and without a unique index, this stays lock-free.
        let guards = self.direct_write_guards().await?;

        // F-48 test seam: parks strictly AFTER the flag read, BEFORE the
        // write. No-op in every non-test build.
        fire_post_barrier_pre_write_test_hook().await;

        self.validate_vector_write(None, values).await?;

        // 1. Validate unique indexes for every value first. Two
        //    layers of check: persisted state (via
        //    `validate_unique_for_create`) AND batch-local seen
        //    map, because two rows within ONE batch with the same
        //    unique value would otherwise both pass the persisted
        //    check and silently overwrite each other in step 3.
        if self.index_manager.has_unique_indexes() {
            // Snapshot unique-index defs ONCE per batch — they are stable for the
            // duration of insert_many (mutated only by DDL). Eliminates 2×N
            // DashMap-iter + N×IndexDefinition::clone seen on the hot path
            // (flamegraph: dashmap::Iter::next 3.2% + lock_shared 0.89%).
            let unique_defs: Vec<IndexDefinition> =
                self.index_manager.iter_unique_indexes().collect();
            // Map: (unique_index_name_interned, canonical key bytes)
            // → first index in the batch that claimed it. The key is the
            // canonical index key (RV-FUNCLIB-5FA455F7) — same numeric
            // encoding as the persisted unique check; NaN rows yield
            // None and are skipped (NaN is not a conflict).
            let mut batch_seen: TFxSet<(u64, Vec<u8>)> = TFxSet::default();
            for (i, v) in values.iter().enumerate() {
                self.index_manager
                    .validate_unique_for_create_with_defs(v, &unique_defs)
                    .await?;
                // Now record this row's unique-index claims so the
                // next iteration sees them.
                for def in &unique_defs {
                    // Batch-local duplicate key: (name_interned, canonical
                    // bytes C) — NOT the physical posting key (design
                    // P34-12 (a)): the digest-form posting key is only a
                    // locator, so two distinct long values sharing a BLAKE3
                    // digest must NOT be flagged as duplicates here. NaN
                    // rows yield None and are skipped (NaN is not a
                    // conflict).
                    if let Some(canonical) =
                        shamir_index::base_index::index_keys::canonical_from_record(v, &def.paths)
                    {
                        if !batch_seen.insert((def.name_interned, canonical)) {
                            return Err(shamir_storage::error::DbError::DuplicateKey(format!(
                                "Unique index '{}' violated within batch (row {} duplicates an earlier row)",
                                def.name_interned, i
                            )));
                        }
                    }
                }
            }
        }

        let table = self.shared_handle();
        let values = stored.into_owned();
        OwnedWrite::new(async move {
            let written = table.write_validated_rows(&values).await;
            drop(guards);
            written
        })
        .await
    }

    /// The part of the batch insert after its validation. Never call it
    /// outside an [`OwnedWrite`]: it must run to its end.
    #[cfg(any(test, feature = "test-util"))]
    async fn write_validated_rows(&self, values: &[InnerValue]) -> DbResult<(Vec<RecordId>, u64)> {
        // 2. Data-store write. When an MvccStore is attached, route the
        //    whole batch through `set_versioned_many_append_only` (III.4) so
        //    `version_cache` and history archival stay consistent with
        //    non-tx writes WHILE collapsing the main writes into a single
        //    `Store::transact` — one fsync instead of N on backends that
        //    override `transact`. The previous per-record `set_versioned`
        //    loop re-introduced the N× fsync amplification this path now
        //    avoids. Without an MvccStore we keep the legacy batched path
        //    (one transaction = one fsync on backends that override
        //    `insert_many`).
        //
        //    #2665: the MVCC route now returns the batch DEFERRED — the
        //    version guards stay armed (versions invisible) while the
        //    counter / index postings and the SSI footprint land below, and
        //    only `token.complete()` publishes them. Ordering guarantee:
        //    footprint visible no later than the versions, and no snapshot
        //    can open at the batch maximum before the postings exist.
        let (ids, batch_version, mut deferred): (Vec<RecordId>, u64, Option<DeferredBatchWrite>) =
            if let Some(mvcc) = &self.mvcc_store {
                let mut ids = Vec::with_capacity(values.len());
                let mut items = Vec::with_capacity(values.len());
                for v in values {
                    let rid = RecordId::new();
                    let bytes = v.to_bytes().map_err(|e| {
                        shamir_storage::error::DbError::Codec(format!(
                            "Failed to serialize InnerValue: {}",
                            e
                        ))
                    })?;
                    // task #532: `set_versioned_many_append_only` is keyed on
                    // `RecordKey` — build the key inline (alloc-free) rather than
                    // `rid.to_bytes()` → store-internal `Bytes`→`RecordKey`.
                    items.push((RecordKey::from_slice(rid.as_bytes()), bytes));
                    ids.push(rid);
                }
                let token = mvcc.set_versioned_many_append_only_deferred(items).await?;
                let ver = token.max_version();
                (ids, ver, Some(token))
            } else {
                let ids = self.table.insert_many(values).await?;
                (ids, 0, None)
            };

        // 3. Plan the sorted postings ONCE: the same op list drives the
        //    physical apply AND the SSI footprint (single `note_row` pass,
        //    one key build — no duplicate planning, #2665).
        let pairs_iter = || ids.iter().zip(values.iter());
        let sorted_ops = self
            .sorted_indexes
            .plan_records_created_batch(pairs_iter(), batch_version);
        let sorted_ops = match sorted_ops {
            Ok(ops) => ops,
            Err(e) => {
                // Nothing settled yet, and the real footprint would be lost
                // with the plan: record a coarse touched-only footprint and
                // complete the durable batch (never settle without a
                // footprint, #2665), then propagate the error.
                self.record_nontx_ssi_footprint(batch_version, &[]);
                if let Some(token) = deferred.take() {
                    token.complete().await;
                }
                return Err(e);
            }
        };

        // 3b. Record the SSI footprint BEFORE ANY version guard commits: one
        //     record at the batch maximum, which every snapshot below or
        //     inside the batch finds above itself. Snapshot registration
        //     reads the contiguous watermark, which stays below the batch
        //     until completion; no snapshot can open at the batch maximum or
        //     between its versions before the postings have landed.
        self.record_nontx_ssi_footprint(batch_version, &sorted_ops);

        // #2665 test seam: parks strictly AFTER the footprint and BEFORE the
        // counter/index awaits and version completion.
        fire_ssi_pre_completion_test_hook().await;

        // 4. counter + indexes (all in info_store).
        let post_write = async {
            self.counter.increment(ids.len() as i64).await?;
            self.index_manager
                .on_records_created_batch(pairs_iter())
                .await?;
            self.index_manager
                .on_records_created_unique_batch(pairs_iter())
                .await?;
            self.sorted_indexes
                .apply_planned_ops(&sorted_ops, batch_version)
                .await?;
            // Hoist the `all_backends()` walk out of the per-record loop below —
            // see `index2_on_insert_with_backends`'s doc: the backend set is
            // stable for the duration of this batch, so re-walking the registry
            // once per record (O(records × backends)) is pure waste versus
            // walking it once and reusing the list (O(backends)).
            let index2_backends = self.index2_registry.all_backends().await;
            for (id, value) in pairs_iter() {
                self.index2_on_insert_with_backends(
                    &index2_backends,
                    id,
                    value,
                    batch_version,
                    true,
                )
                .await?;
            }

            // 5. Bump the watchdog. Every AUTO_VERIFY_EVERY_N_WRITES
            //    operations a background verify fires and logs any
            //    inconsistency. Non-blocking, single-flight, best-
            //    effort signal.
            self.bump_write_counter(ids.len() as u64);
            Ok(())
        };
        let post_result: DbResult<()> = post_write.await;
        if let Some(mut token) = deferred {
            // Commit every batch version except the highest, park the second
            // #2665 test seam (watermark = max - 1, footprint recorded),
            // then publish the batch maximum last.
            token.commit_prefix();
            fire_ssi_post_postings_pre_last_commit_test_hook().await;
            token.complete().await;
            self.retire_nontx_ssi_footprint();
        }
        post_result?;
        Ok((ids, batch_version))
    }

    /// Delete returns false without allocating a version if the record is absent.
    ///
    /// Once started, poll it to its end or drop it: until then it can hold the
    /// lock of its row, and another write of the row, or of a row that shares
    /// the lock, waits for it. The same holds for `set`.
    pub async fn delete(&self, id: RecordId) -> DbResult<bool> {
        let (removed, _version) = self.delete_returning_version(id).await?;
        Ok(removed)
    }

    /// Public direct set returns true for creation and false for replacement.
    pub async fn set(&self, id: RecordId, value: &InnerValue) -> DbResult<bool> {
        let (created, _version) = self.set_returning_version(id, value).await?;
        Ok(created)
    }

    /// Number of records: O(1) from the counter. A counter that is not exact
    /// (see `RecordCounter`) is counted once first; writes to the table wait
    /// for that scan.
    pub async fn count(&self) -> DbResult<usize> {
        self.ensure_repo_readable()?;
        if let Some(rows) = self.known_count().await? {
            return Ok(rows as usize);
        }
        Box::pin(self.count_once()).await
    }

    /// The count without a scan, when the counter is exact.
    async fn known_count(&self) -> DbResult<Option<u64>> {
        if self.counter.is_exact().await? {
            return self.counter.get().await.map(Some);
        }
        Ok(None)
    }

    /// The version that every applied row is at or below; 0 without versions.
    fn allocated_version(&self) -> u64 {
        self.mvcc_store_ref()
            .map_or(0, |mvcc| mvcc.allocated_version())
    }

    /// Never waits for DDL (the caller may hold what that wait would need):
    /// while DDL runs, scan and keep nothing.
    async fn count_once(&self) -> DbResult<usize> {
        if self.ensure_attached().is_ok() {
            if let Some(permit) = self.write_domain.try_admit() {
                if let Ok(admission) = self.ddl_admission.clone().try_lock_owned() {
                    let _barrier = self
                        .raise_write_barrier(REGULAR_INDEX_CREATE, admission)
                        .await;
                    return Ok(self.settle_count(&permit).await? as usize);
                }
            }
        }
        let version = self.allocated_version();
        Ok(self.live_rows(version, u64::MAX).await? as usize)
    }

    /// [`count`](Self::count) for a caller that holds repository admission.
    pub async fn count_admitted(&self, permit: &RepoWritePermit) -> DbResult<u64> {
        if let Some(rows) = self.known_count().await? {
            return Ok(rows);
        }
        Box::pin(async {
            let _barrier = self
                .begin_write_barrier_admitted(REGULAR_INDEX_CREATE, permit)
                .await;
            self.settle_count(permit).await
        })
        .await
    }

    /// Writers must be held out.
    async fn settle_count(&self, permit: &RepoWritePermit) -> DbResult<u64> {
        match self.known_count().await? {
            Some(rows) => Ok(rows),
            None => self.recount(permit).await,
        }
    }

    /// Count the rows and keep the number. Writers must be held out.
    ///
    /// It is not kept beside a commit that broke off: the drain applies its rows
    /// during the scan or after it.
    pub(crate) async fn recount(&self, permit: &RepoWritePermit) -> DbResult<u64> {
        let unreplayed = self.has_unreplayed_commit();
        let version = self.allocated_version();
        let rows = self.live_rows(version, u64::MAX).await?;
        if unreplayed {
            return Ok(rows);
        }
        self.counter.set_to_admitted(rows, permit).await?;
        Ok(rows)
    }

    /// Records as of `version`, stopping once `limit` is reached. At the
    /// allocated version these are all applied ones.
    async fn live_rows(&self, version: u64, limit: u64) -> DbResult<u64> {
        let mut rows = 0u64;
        if let Some(mvcc) = self.mvcc_store_ref() {
            let stream = mvcc.snapshot_stream(FULL_SCAN_BATCH, version);
            futures::pin_mut!(stream);
            while rows < limit {
                let Some(batch) = stream.next().await else {
                    break;
                };
                rows += batch?.len() as u64;
            }
        } else {
            let mut stream = self.table.data_store().iter_stream(FULL_SCAN_BATCH);
            while rows < limit {
                let Some(batch) = stream.next().await else {
                    break;
                };
                rows += batch?.len() as u64;
            }
        }
        Ok(rows)
    }

    /// Whether the table holds no record, read from the records themselves: a
    /// proof must not rest on the counter. Writers must be held out.
    pub async fn is_proven_empty(&self) -> DbResult<bool> {
        self.ensure_repo_readable()?;
        if self.counter.is_exact().await? && self.counter.get().await? != 0 {
            return Ok(false);
        }
        self.holds_no_row().await
    }

    /// No row, nor a commit that still has to be applied.
    async fn holds_no_row(&self) -> DbResult<bool> {
        if self.has_unreplayed_commit() {
            return Ok(false);
        }
        Ok(self.live_rows(self.allocated_version(), 1).await? == 0)
    }

    /// Run at table open, before any writer has the manager: an empty table
    /// counts zero. Best-effort, a failure leaves the count to `count`.
    pub async fn settle_count_at_open(&self) {
        if !self.write_domain.count_probe_allowed() {
            return;
        }
        if let Ok(false) = self.counter.is_exact().await {
            if let Ok(true) = self.holds_no_row().await {
                if let Err(e) = self.counter.assume_exact(0).await {
                    log::warn!("table '{}': cannot settle its count: {e}", self.name);
                }
            }
        }
    }

    /// Get a record by RecordId
    pub async fn get(&self, id: RecordId) -> DbResult<InnerValue> {
        self.ensure_repo_readable()?;
        // Test-only fault injection (F-65 seam): forces the read to fail with a
        // genuine error.
        #[cfg(any(test, feature = "test-util"))]
        if let Some(hook) = TEST_READ_ONE_TX_BYTES_FAILURE.get() {
            if let Some(err) = hook.take_injected(self.table_token(), id) {
                return Err(err);
            }
        }
        if let Some(mvcc) = self.mvcc_store_ref() {
            match mvcc.get_current_bytes(id.as_bytes()).await? {
                Some(bytes) => InnerValue::from_bytes(bytes)
                    .map_err(|e| DbError::Codec(format!("Failed to deserialize InnerValue: {e}"))),
                None => Err(DbError::NotFound(format!("record not found: {id:?}"))),
            }
        } else {
            self.table.get(id).await
        }
    }

    /// Vectored current-version read through the seam. FINAL-A: when an
    /// MvccStore is attached, reads from the version log (`get_current`);
    /// otherwise falls through to the raw `table.get_many` (data_store).
    /// Returns `None` for a slot when the key is absent or tombstoned.
    pub async fn get_many(&self, ids: &[RecordId]) -> DbResult<Vec<Option<InnerValue>>> {
        self.ensure_repo_readable()?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(mvcc) = self.mvcc_store_ref() {
            // L3: batched MVCC read — one history.get_many for warm keys.
            let batch_keys: Vec<Bytes> = ids.iter().map(|id| id.to_bytes()).collect();
            let raw = mvcc.get_current_many(&batch_keys).await?;
            let mut out = Vec::with_capacity(raw.len());
            for slot in raw {
                match slot {
                    Some(bytes) => {
                        let v = InnerValue::from_bytes(bytes).map_err(|e| {
                            DbError::Codec(format!("Failed to deserialize InnerValue: {e}"))
                        })?;
                        out.push(Some(v));
                    }
                    None => out.push(None),
                }
            }
            Ok(out)
        } else {
            self.table.get_many(ids).await
        }
    }

    /// Byte-level single-record read — returns the raw storage bytes WITHOUT
    /// decoding to `InnerValue`. Callers wrap in `RecordView::new(&bytes)` for
    /// zero-copy field access. The `InnerValue`-decoding `get` is kept for
    /// the aggregate pipeline and other callers that need the full tree.
    pub async fn get_bytes(&self, id: RecordId) -> DbResult<Option<Bytes>> {
        self.ensure_repo_readable()?;
        if let Some(mvcc) = self.mvcc_store_ref() {
            mvcc.get_current_bytes(id.as_bytes()).await
        } else {
            match self
                .table
                .data_store()
                .get(RecordKey::from_slice(id.as_bytes()))
                .await
            {
                Ok(b) => Ok(Some(b)),
                Err(DbError::NotFound(_)) => Ok(None),
                Err(e) => Err(e),
            }
        }
    }

    /// The newest applied value of a row, visible yet or not. The other reads
    /// stop at the committed version, which a pending version of another table
    /// holds back.
    ///
    /// For a caller that holds the row or the table it is the value the next
    /// write replaces and the index entries stand for.
    #[doc(hidden)]
    pub async fn get_applied_bytes(&self, id: RecordId) -> DbResult<Option<Bytes>> {
        self.ensure_repo_readable()?;
        // Test-only fault injection (F-65 seam): makes the pre-read of a write
        // fail with a genuine error, or return garbage.
        #[cfg(any(test, feature = "test-util"))]
        if let Some(hook) = TEST_READ_ONE_TX_BYTES_FAILURE.get() {
            if let Some(err) = hook.take_injected(self.table_token(), id) {
                return Err(err);
            }
            if let Some(bytes) = hook.take_corrupt(self.table_token(), id) {
                return Ok(Some(bytes));
            }
        }
        match self.mvcc_store_ref() {
            // Not `u64::MAX`: above it is only what a stopped process left.
            Some(mvcc) => mvcc.get_at(id.as_bytes(), mvcc.allocated_version()).await,
            None => self.get_bytes(id).await,
        }
    }

    /// [`get_applied_bytes`](Self::get_applied_bytes), decoded.
    pub(crate) async fn get_applied(&self, id: RecordId) -> DbResult<Option<InnerValue>> {
        self.get_applied_bytes(id)
            .await?
            .map(InnerValue::from_bytes)
            .transpose()
            .map_err(|e| DbError::Codec(format!("Failed to deserialize InnerValue: {e}")))
    }

    /// [`get_applied`](Self::get_applied) of many rows.
    pub(crate) async fn get_many_applied(
        &self,
        ids: &[RecordId],
    ) -> DbResult<Vec<Option<InnerValue>>> {
        let Some(mvcc) = self.mvcc_store_ref() else {
            return self.get_many(ids).await;
        };
        self.ensure_repo_readable()?;
        let keys: Vec<Bytes> = ids.iter().map(|id| id.to_bytes()).collect();
        mvcc.get_at_many(&keys, mvcc.allocated_version())
            .await?
            .into_iter()
            .map(|row| {
                row.map(InnerValue::from_bytes)
                    .transpose()
                    .map_err(|e| DbError::Codec(format!("Failed to deserialize InnerValue: {e}")))
            })
            .collect()
    }

    /// Vectored byte-level read — returns raw storage bytes for each id
    /// WITHOUT decoding to `InnerValue`. Returns `None` for missing/tombstoned
    /// keys. Callers wrap each `Bytes` in `RecordView::new(&bytes)` for
    /// zero-copy field access. The `InnerValue`-decoding `get_many` is kept
    /// for the aggregate pipeline.
    pub async fn get_many_bytes(&self, ids: &[RecordId]) -> DbResult<Vec<Option<Bytes>>> {
        self.ensure_repo_readable()?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(mvcc) = self.mvcc_store_ref() {
            // L3: batched MVCC read — one history.get_many for warm keys.
            let batch_keys: Vec<Bytes> = ids.iter().map(|id| id.to_bytes()).collect();
            mvcc.get_current_many(&batch_keys).await
        } else {
            let keys: Vec<RecordKey> = ids
                .iter()
                .map(|id| RecordKey::from_slice(id.as_bytes()))
                .collect();
            self.table.data_store().get_many(keys).await
        }
    }

    /// tx-aware vectored byte-level read for the filtered-ANN path (V3.1).
    ///
    /// Falls through to `get_many_bytes` when `tx` is `None`. When `tx` is
    /// `Some`, resolves each id against the tx's staging store FIRST (so
    /// staged inserts are visible as bytes), then the committed snapshot for
    /// Snapshot/Serializable or latest committed state for Pessimistic.
    /// A staged `Remove` yields `None` (the record is gone from this tx's
    /// view). This mirrors the `StagingStore::get` read-through contract but
    /// in vectored form.
    #[doc(hidden)]
    pub async fn get_many_bytes_tx(
        &self,
        ids: &[RecordId],
        tx: Option<&shamir_tx::TxContext>,
    ) -> DbResult<Vec<Option<Bytes>>> {
        self.ensure_repo_readable()?;
        // Fast path: no tx → plain vectored read.
        let tx = match tx {
            None => return self.get_many_bytes(ids).await,
            Some(t) => t,
        };
        let snapshot_read = matches!(
            tx.isolation,
            shamir_tx::IsolationLevel::Snapshot | shamir_tx::IsolationLevel::Serializable
        );
        let token = self.table_token();
        // Resolve staging first; absent staging still reads the transaction's
        // snapshot for Snapshot/Serializable, latest state for Pessimistic.
        let staging_opt = tx.write_set.get(&token);
        match staging_opt {
            None => {
                if let Some(mvcc) = self.mvcc_store_ref().filter(|_| snapshot_read) {
                    let keys: Vec<Bytes> = ids.iter().map(|id| id.to_bytes()).collect();
                    mvcc.get_at_many(&keys, tx.snapshot_version).await
                } else {
                    self.get_many_bytes(ids).await
                }
            }
            Some(staging) => {
                // For each id: check staging first, then fall through to the
                // committed store. The staging probe is sync (TMap lookup),
                // so we batch the committed-store fallback into one get_many.
                let mut out: Vec<Option<Bytes>> = Vec::with_capacity(ids.len());
                let mut fallback_idxs: Vec<usize> = Vec::new();
                let mut fallback_keys: Vec<Bytes> = Vec::new();
                for (i, id) in ids.iter().enumerate() {
                    let key = id.to_bytes();
                    match staging.staged_op(&key) {
                        Some(shamir_tx::staging_store::StagedKind::Set(b)) => {
                            out.push(Some(b));
                        }
                        Some(shamir_tx::staging_store::StagedKind::Removed) => {
                            out.push(None);
                        }
                        None => {
                            out.push(None); // placeholder; resolved below
                            fallback_idxs.push(i);
                            fallback_keys.push(key);
                        }
                    }
                }
                // Batch-resolve the non-staged ids from the committed store.
                if !fallback_keys.is_empty() {
                    let committed = if let Some(mvcc) = self.mvcc_store_ref() {
                        if snapshot_read {
                            mvcc.get_at_many(&fallback_keys, tx.snapshot_version)
                                .await?
                        } else {
                            mvcc.get_current_many(&fallback_keys).await?
                        }
                    } else {
                        // Boundary: `fallback_keys` is `Bytes` (also fed by-ref
                        // to the mvcc branch); `get_many` takes `RecordKey`.
                        let keys: Vec<RecordKey> =
                            fallback_keys.into_iter().map(Into::into).collect();
                        self.table.data_store().get_many(keys).await?
                    };
                    for (slot, bytes) in fallback_idxs.into_iter().zip(committed) {
                        out[slot] = bytes;
                    }
                }
                Ok(out)
            }
        }
    }
}
