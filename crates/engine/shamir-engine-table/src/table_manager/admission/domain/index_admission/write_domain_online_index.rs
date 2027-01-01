use super::barriers::UnreplayedRow;
use super::index_rename_start::HashRename;
use super::TableManager;
use futures::StreamExt;
use shamir_collections::{TFxMap, TFxSet};
use shamir_engine_repo::RepoWritePermit;
use shamir_index::base_index::index_info_item::IndexInfoItem;
use shamir_index::base_index::index_keys::{build_posting_key, regular_index_entry, IndexEntry};
use shamir_storage::error::DbResult;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

/// A row that changed during an online build, as its postings stand now.
struct CaughtUpRow {
    /// Version of the row just before it was read, 0 when unknown.
    version: u64,
    /// Its entry then, `None` without one.
    entry: Option<IndexEntry>,
}

/// What an online build carries from Phase B+A to its end (#1088).
pub(crate) struct PhaseBAResult {
    /// Keeps the versions from `pin` on readable; must live through Phase C/D.
    pub guard: shamir_tx::SnapshotGuard,
    pub pin: u64,
    paths: Vec<IndexInfoItem>,
    caught_up: TFxMap<RecordId, CaughtUpRow>,
}

impl TableManager {
    /// #1087: Phase B (micro-barrier) + Phase A (barrier-free backfill) for online CREATE INDEX.
    ///
    /// Performs the first two phases of online CREATE INDEX orchestration (RFC v2).
    /// Returns `Ok(true)` on success, `Ok(false)` if online build is unavailable
    /// (changefeed not wired), or `Err` on failure.
    ///
    /// Phase B: acquire barrier, open snapshot, register at Building, mark in-flight.
    /// Phase A: barrier-free scan via `mvcc_store().snapshot_stream()`, backfill postings.
    ///
    /// The index remains in `Building` state after this method returns (Phase C+D
    /// flip to Ready happens in #1088). The in-flight registry and dirty-set remain
    /// active, so concurrent writes during Phase A are captured.
    /// - `index_def`: Index definition with `state` already set to `Building` by the caller.
    /// - `batch_size`: Batch size for the `snapshot_stream` scan (same role as
    ///   `list_stream`'s parameter).
    ///
    /// #1089: Phase C (catch-up loop) + Phase D (publish barrier) for online CREATE INDEX.
    ///
    /// Phase B+A backfill (returns SnapshotGuard for Phase C/D use).
    ///
    /// Phase B holds the write barrier (`REGULAR_INDEX_CREATE`) across the snapshot
    /// pin and registration. Phase A runs barrier-free — the snapshot is versioned,
    /// so concurrent writes are visible to the dirty-set capture mechanism (activated
    /// by `mark_build_in_flight` in Phase B) but do not interfere with the scan.
    ///
    /// Returns `Ok(None)` when changefeed is not wired (online build unavailable).
    /// Returns `Ok(Some(PhaseBAResult))` on success, whose `guard`
    /// must be kept alive through Phase C/D (it pins the version for pin-time reads).
    ///
    /// A `rename` begins once nothing can refuse the build any more.
    pub(in crate::table_manager) async fn phase_b_a_backfill_for(
        &self,
        name: &str,
        index_def: shamir_index::base_index::index_definition::IndexDefinition,
        batch_size: usize,
        rename: Option<&HashRename<'_>>,
        permit: &RepoWritePermit,
    ) -> DbResult<Option<PhaseBAResult>> {
        self.write_domain.debug_check_permit(permit);
        let name_interned = index_def.name_interned;

        // ── Phase B: micro-barrier (raise → drain → lock) ──────────────────────
        // F-70 (#897): canonical drain-then-lock acquisition — raise
        // `REGULAR_INDEX_CREATE`, drain in-flight fast-path writers, THEN take
        // `unique_write_lock`. This order is load-bearing (see F-70 deadlock
        // proof in `writer_drain_barrier.rs` and `f70_lock_order_inversion_tests.rs`).
        //
        // No commit that broke off is left below the pin: the scan could miss
        // its rows, and nothing captures them.
        let (_barrier, _uwl_guard) = self
            .begin_build_barrier_admitted(
                shamir_index::base_index::write_barrier_flags::REGULAR_INDEX_CREATE,
                permit,
            )
            .await?;
        self.write_domain.sync_wal().await?;

        // R0-C (#1010): cross-family name-uniqueness preflight, done WHILE
        // holding `ddl_admission` (via the barrier above) — see
        // `any_index_exists`'s doc and `create_index`'s matching check for
        // why the admission-guarded window (not a handler-layer check before
        // admission) is what closes the TOCTOU gap. `index_exists` (this
        // family's own occupancy) is enforced by `register_index_at_building`
        // below; this additionally rejects a name already used by ANY OTHER family.
        if self.any_index_exists(name).await {
            return Err(shamir_storage::error::DbError::KeyExists(format!(
                "index '{name}' already exists on this table (possibly in a different \
                 index family — names are unique per table across all families)"
            )));
        }

        // Read the allocation high water only AFTER raise → drain → lock.
        // It is an exact cut for this table: pre-barrier writers have drained,
        // slow-path writers are excluded by the lock, and later writes enter
        // the dirty-set before the barrier is released. Versions parked on
        // other tables can hold W back without hiding this table's rows.
        // If changefeed is absent, return the fallback signal.
        let Some(guard) = self.open_index_build_snapshot().await else {
            // Barrier guard drops here (RAII), releasing bit+lock.
            return Ok(None);
        };

        let pin = guard.version();

        // Capture paths before moving index_def.
        let paths = index_def.paths.clone();

        if let Some(rename) = rename {
            rename.begin().await?;
        }

        // ── Register at Building (same sequence as create_index_from_stream Phase 1) ──
        // F-72 (#899, P0): register first at Building, durably persist, then
        // backfill. This makes the index planner-invisible until Phase D flips
        // it to Ready, avoiding half-populated index queries.
        //
        // #1058: in-flight first, so that whoever plans against the new
        // definition captures its rows. Staging does not wait for the barrier:
        // an update planned between the two would take the old entry away
        // before Phase A writes it.
        self.index_manager.mark_build_in_flight(name_interned);
        if let Err(error) = self
            .index_manager
            .register_index_at_building(index_def)
            .await
        {
            self.index_manager.clear_build_in_flight(name_interned);
            return Err(error);
        }

        // P-1060: test seam - pause after mark_build_in_flight, before dropping barrier.
        // At this point: Building is durably persisted, in-flight flag is set,
        // barrier is still held.
        #[cfg(any(test, feature = "test-util"))]
        {
            if let Some(hook) = self.phase_b_pause_hook.load_full() {
                hook.wait_at_window().await;
            }
        }

        // ── Drop barrier guards (RAII) ─────────────────────────────────────────
        // Phase A is barrier-free — writers must be able to proceed while we scan.
        // The SnapshotGuard (`guard`) stays alive through Phase A to pin the
        // version floor, but the barrier bit and lock are released now.
        drop(_barrier);
        drop(_uwl_guard);

        // ── Phase A: barrier-free backfill scan ─────────────────────────────────
        // `guard` (SnapshotGuard) remains alive through the scan — it pins the
        // version floor for the snapshot_stream. Writers can now proceed
        // concurrently; any write that touches the indexed paths is captured
        // in the dirty-set (activated by mark_build_in_flight above). Phase C
        // (#1088) drains and applies those deltas.

        // Precondition kept explicit: `open_index_build_snapshot` succeeding
        // implies an attached MVCC store (the backfill stream below pins a
        // version, which only exists on an MVCC-backed table).
        let _mvcc = self.mvcc_store().ok_or_else(|| {
            shamir_storage::error::DbError::Internal(
                "phase_b_a_backfill: mvcc_store unavailable but open_index_build_snapshot succeeded"
                    .to_string(),
            )
        })?;

        // Stream from the pinned snapshot (same at_version for all batches).
        // Task #2202: the shared backfill scan source — serial
        // `snapshot_stream` at this pin for small estimates, parallel
        // key-range chunks (`snapshot_stream_range` at the SAME pin, #2200
        // ordered bounded merge) for a large table. `guard` below still pins
        // the version floor; the dirty-set catch-up (Phase C) is untouched.
        // STRICT decode: the pre-#2202 online scan failed closed on a
        // non-16-byte record key (`Failed to parse RecordId from key`); the
        // shared relaxed decode would silently skip such rows, so the online
        // Phase A scan keeps the old fail-closed contract via the strict
        // twin stream.
        let stream = self.backfill_record_stream_strict(batch_size, Some(pin));

        // Adapt each batch: decode the RecordCow rows to decoded InnerValues.
        let posting_stream = stream.map(move |batch_result| {
            batch_result.and_then(|batch| {
                batch
                    .into_iter()
                    .map(|(record_id, cow)| {
                        let inner_value = cow.into_inner().map_err(|e| {
                            shamir_storage::error::DbError::Internal(format!(
                                "Failed to decode InnerValue: {e}"
                            ))
                        })?;
                        Ok((record_id, inner_value))
                    })
                    .collect::<DbResult<Vec<_>>>()
            })
        });

        // ── Backfill: batch-write postings (same pattern as create_index_from_stream Phase 2) ──
        let mut count = 0usize;

        let backfill_start = std::time::Instant::now();
        let mut last_progress_log = std::time::Instant::now();
        let mut batch_no = 0u64;
        const BACKFILL_PROGRESS_LOG_INTERVAL: std::time::Duration =
            std::time::Duration::from_secs(5);

        let mut posting_stream = Box::pin(posting_stream);

        while let Some(batch_result) = posting_stream.next().await {
            // Test seam: pause mid-scan after processing at least one batch.
            #[cfg(any(test, feature = "test-util"))]
            {
                if batch_no == 1 {
                    if let Some(hook) = self.online_index_backfill_hook.load_full() {
                        hook.wait_at_window().await;
                    }
                }
            }

            let batch = batch_result.map_err(|e| {
                let detail = format!(
                    "CREATE INDEX '{name_interned}': online build backfill (Phase A) failed: {e}. \
                         The index is Building (planner-invisible) but under-populated."
                );
                log::error!("{}", detail);
                shamir_index::backend::contextualize_db_error(e, detail)
            })?;

            // Declare per-batch accumulators FRESH inside the loop (no shadowing).
            let mut posting_writes: Vec<(bytes::Bytes, bytes::Bytes)> = Vec::with_capacity(131_072);
            let mut cache_index_keys: Vec<bytes::Bytes> = Vec::with_capacity(131_072);

            for (record_id, value) in &batch {
                if let Some((index_key, value)) = regular_index_entry(name_interned, value, &paths)
                {
                    let posting_key = build_posting_key(&index_key, record_id);
                    posting_writes.push((posting_key, value));
                    cache_index_keys.push(index_key);
                    count += 1;
                }
            }

            if !posting_writes.is_empty() {
                // Use the new IndexManager helper to write the batch and clear cache.
                self.index_manager
                    .write_postings_batch(posting_writes, cache_index_keys)
                    .await
                    .map_err(|e| {
                        let detail = format!(
                            "CREATE INDEX '{name_interned}': online build backfill (Phase A) \
                             failed: {e}. The index is Building (planner-invisible) but \
                             under-populated."
                        );
                        log::error!("{}", detail);
                        shamir_index::backend::contextualize_db_error(e, detail)
                    })?;
            }

            batch_no += 1;
            if last_progress_log.elapsed() >= BACKFILL_PROGRESS_LOG_INTERVAL {
                log::info!(
                    "CREATE INDEX '{}': online backfill (Phase A) in progress — {} rows \
                     indexed across {} batches ({:.1}s elapsed)",
                    name_interned,
                    count,
                    batch_no,
                    backfill_start.elapsed().as_secs_f64()
                );
                last_progress_log = std::time::Instant::now();
            }
        }

        // ── Return SnapshotGuard and pin to caller (Phase C/D) ─────────────────────
        // The guard must stay alive through Phase C/D to support pin-time reads.
        // Caller is responsible for dropping it after Phase D completes.
        log::info!(
            "CREATE INDEX '{}': Phase B+A completed — {} rows indexed in {:.1}s, index \
             left in Building state (dirty-set capture active)",
            name_interned,
            count,
            backfill_start.elapsed().as_secs_f64()
        );

        Ok(Some(PhaseBAResult {
            guard,
            pin,
            paths,
            caught_up: TFxMap::default(),
        }))
    }

    #[cfg(test)]
    pub(crate) async fn phase_b_a_backfill(
        &self,
        name: &str,
        index_def: shamir_index::base_index::index_definition::IndexDefinition,
        batch_size: usize,
        permit: &RepoWritePermit,
    ) -> DbResult<Option<PhaseBAResult>> {
        self.phase_b_a_backfill_for(name, index_def, batch_size, None, permit)
            .await
    }

    pub(crate) async fn phase_c_d_catchup_and_publish(
        &self,
        name_interned: u64,
        mut phase_ba: PhaseBAResult,
        permit: &RepoWritePermit,
    ) -> DbResult<()> {
        self.write_domain.debug_check_permit(permit);

        // ── Phase C: barrier-free catch-up loop ─────────────────────────────
        for (iteration, _) in (0..Self::CATCHUP_ITERATION_CAP).enumerate() {
            // P-1060: test seam - pause at the top of the catch-up loop (first iteration).
            // At this point: Building is on disk, Phase A postings are durable,
            // SnapshotGuard is held, no barrier.
            #[cfg(any(test, feature = "test-util"))]
            {
                if iteration == 0 {
                    if let Some(hook) = self.phase_c_pause_hook.load_full() {
                        hook.wait_at_window().await;
                    }
                }
            }

            let _ = iteration; // Used in cfg(test) block above

            if !self.catch_up_round(name_interned, &mut phase_ba).await? {
                break;
            }
        }

        // ── Phase D: short publish barrier ──────────────────────────────────
        let (_barrier, _uwl_guard) = self
            .begin_write_barrier_admitted(
                shamir_index::base_index::write_barrier_flags::REGULAR_INDEX_CREATE,
                permit,
            )
            .await;
        self.write_domain.sync_wal().await?;

        // P-1060: test seam - pause after barrier acquisition, before final residual drain.
        // At this point: Building is STILL on disk (the flip is the last step),
        // barrier is held.
        #[cfg(any(test, feature = "test-util"))]
        {
            if let Some(hook) = self.phase_d_pause_hook.load_full() {
                hook.wait_at_window().await;
            }
        }

        // Final residual — whatever accumulated since the loop above's last
        // drain. Bounded by construction (the loop only exits on empty or cap).
        self.catch_up_rest(name_interned, &mut phase_ba).await?;

        // Flip Building -> Ready + persist — mirror index_manager.rs:1645-1673
        // (create_index_from_stream's Phase 3) EXACTLY: flip in-memory first,
        // then save_index_info(), matching the existing publish-then-persist
        // ordering invariant (F-72/#899) documented there.
        self.index_manager
            .flip_to_ready(name_interned)
            .await
            .map_err(|e| {
                let detail = format!(
                    "CREATE INDEX '{name_interned}': catch-up completed and the \
                     index was flipped to Ready in memory, but the final durable \
                     persist of the Ready state (Phase D) failed: {e}. The index is \
                     queryable in THIS process but durably Building on disk — a \
                     restart will reload it as Building (planner-invisible). Call \
                     TableManager::verify() to confirm state, or \
                     TableManager::repair() to rebuild it."
                );
                log::error!("{}", detail);
                shamir_index::backend::contextualize_db_error(e, detail)
            })?;

        self.index_manager.clear_build_in_flight(name_interned);

        drop(phase_ba.guard); // release the pin — Phase C/D's last use of get_at(pin) was above.
                              // _barrier / _uwl_guard drop via RAII at function end.

        Ok(())
    }

    /// One round of Phase C: bring the postings of the rows captured so far to
    /// their newest applied values. `false` when nothing was captured.
    pub(crate) async fn catch_up_round(
        &self,
        name_interned: u64,
        phase_ba: &mut PhaseBAResult,
    ) -> DbResult<bool> {
        let dirty = self.index_manager.drain_dirty_set(name_interned);
        if dirty.is_empty() {
            return Ok(false);
        }
        self.apply_catchup_for_ids(name_interned, &dirty, phase_ba, &TFxMap::default())
            .await?;
        Ok(true)
    }

    /// The last round, with writers held out: the rows captured since, and the
    /// rows that changed after their round. A transaction captures its rows
    /// while it plans them, before they are applied, so a round may take them
    /// too early.
    ///
    /// A commit that broke off since Phase B is applied after the build: the
    /// drain waits for the admission that the build holds. Its rows come from
    /// its journal entry.
    async fn catch_up_rest(
        &self,
        name_interned: u64,
        phase_ba: &mut PhaseBAResult,
    ) -> DbResult<()> {
        let unreplayed = self.unreplayed_rows()?;
        let mut rest: TFxSet<RecordId> = self
            .index_manager
            .drain_dirty_set(name_interned)
            .into_iter()
            .collect();
        rest.extend(unreplayed.keys().copied());
        if let Some(mvcc) = self.mvcc_store_ref() {
            rest.extend(
                phase_ba
                    .caught_up
                    .iter()
                    .filter(|(id, row)| mvcc.version_of(id.as_bytes()) != row.version)
                    .map(|(id, _)| *id),
            );
        }
        if rest.is_empty() {
            return Ok(());
        }
        let rest: Vec<RecordId> = rest.into_iter().collect();
        self.apply_catchup_for_ids(name_interned, &rest, phase_ba, &unreplayed)
            .await
    }

    /// Shared by both: one batched read of `ids` and one `apply_catchup_batch`
    /// from the entries they have (of the value at the pin, or of an earlier
    /// round) to those of the newest applied value, or of a newer one in
    /// `unreplayed`. Not of the committed one: a captured row may not be visible
    /// yet, and it is not captured again.
    async fn apply_catchup_for_ids(
        &self,
        name_interned: u64,
        ids: &[RecordId],
        phase_ba: &mut PhaseBAResult,
        unreplayed: &TFxMap<RecordId, UnreplayedRow>,
    ) -> DbResult<()> {
        let mvcc = self.mvcc_store_ref().ok_or_else(|| {
            shamir_storage::error::DbError::Internal(
                "apply_catchup_for_ids: mvcc_store unavailable mid-catchup".to_string(),
            )
        })?;

        let first_time: Vec<bytes::Bytes> = ids
            .iter()
            .filter(|id| !phase_ba.caught_up.contains_key(*id))
            .map(|id| id.to_bytes())
            .collect();
        let mut at_pin = mvcc
            .get_at_many(&first_time, phase_ba.pin)
            .await?
            .into_iter();
        // Before the values: a row applied in between counts as changed.
        let versions: Vec<u64> = ids
            .iter()
            .map(|id| mvcc.version_of(id.as_bytes()))
            .collect();
        let at_now = self.get_many_applied(ids).await?;
        self.write_domain.sync_wal().await?;

        let mut deltas = Vec::with_capacity(ids.len());
        for ((id, version), now) in ids.iter().zip(versions).zip(at_now) {
            let entry_of =
                |row: &InnerValue| regular_index_entry(name_interned, row, &phase_ba.paths);
            let newest = match unreplayed.get(id) {
                Some(row) if row.version > version => row.value.as_ref(),
                _ => now.as_ref(),
            };
            let entry = newest.and_then(entry_of);
            let has = match phase_ba.caught_up.get(id) {
                Some(earlier) => earlier.entry.clone(),
                None => at_pin
                    .next()
                    .flatten()
                    .map(InnerValue::from_bytes)
                    .transpose()
                    .map_err(|e| {
                        shamir_storage::error::DbError::Internal(format!(
                            "Phase C: failed to decode pin-time value: {e}"
                        ))
                    })?
                    .as_ref()
                    .and_then(entry_of),
            };
            let row = CaughtUpRow {
                version,
                entry: entry.clone(),
            };
            phase_ba.caught_up.insert(*id, row);
            deltas.push((*id, has, entry));
        }

        self.index_manager
            .apply_catchup_batch(name_interned, deltas)
            .await
    }
}
