use std::panic::AssertUnwindSafe;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::FutureExt;
use shamir_collections::TFxMap;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::Store;
use shamir_tx::{CancelHandle, RequestCancelled, WaitState};

use crate::repo::index_undo::{discard_index_undo_all, save_index_undo_floor};
#[cfg(any(test, feature = "test-util"))]
use crate::tx::clean_horizon::checkpoint::test_seam;
use crate::tx::commit::core::repo_core::LiveToken;
use crate::tx::commit::core::RepoCore;
use crate::tx::materialize::interner_delta_safe_to_truncate;

use super::Drainer;

use crate::tx::drain::sweep::history_sweep::HistorySweep;
use crate::tx::drain::sweep::journal_retention::JournalRetention;

/// Longest park of an idle repository's drain; also the pause between two
/// rounds of the history sweep and the journal retention.
const IDLE_INTERVAL: Duration = Duration::from_secs(10);

impl Drainer {
    async fn seed_startup(
        &self,
        repo: &RepoCore,
        entries: Vec<shamir_wal::WalEntryV2>,
    ) -> DbResult<()> {
        let _replay_guard = self.replaying.lock().await;
        let durable = repo.tx_gate().await?.durable_watermark();
        self.seed_from_recover(
            entries
                .into_iter()
                .filter(|entry| entry.commit_version > durable)
                .collect(),
        );
        Ok(())
    }

    /// Test seam: the startup-seed suite is compiled by the facade.
    #[cfg(any(test, feature = "test-util"))]
    #[doc(hidden)]
    pub async fn test_seed_startup(
        &self,
        repo: &RepoCore,
        entries: Vec<shamir_wal::WalEntryV2>,
    ) -> DbResult<()> {
        self.seed_startup(repo, entries).await
    }

    /// CRIT-2 (#436): re-check every version in `pending_unsafe` against the
    /// CURRENT interner hwm (dropping any that are now confirmed safe), then
    /// compute the truncation ceiling as `min(durable_watermark,
    /// min_key(pending_unsafe) - 1)` and attempt F6b truncation up to it.
    ///
    /// Called both at the end of `drain_step`'s normal per-entry pass AND
    /// from the `dur >= vis` early-return path — the interner can catch up
    /// without any new commit (e.g. a background `InternerManager::persist`
    /// tick), so truncation must be independently re-attempted even when
    /// there is nothing new to replay; otherwise a pending-unsafe entry
    /// would wedge truncation forever once `durable_watermark` reaches
    /// `visibility`.
    ///
    /// Replay callers serialize on `replaying`; this helper is only called
    /// under that guard and never acquires it again. The ceiling is recomputed
    /// from `pending_unsafe` and the current durable watermark on every pass.
    pub(super) async fn settle_and_truncate(&self, repo: &RepoCore) -> DbResult<()> {
        // Recovery markers: one write per pass. No segment below `durable` may
        // go before the stored marker covers it.
        let gate = repo.tx_gate().await?;
        let durable = gate.durable_watermark();
        let marker_stored = self.persist_drained_marker(repo, &gate, durable).await;

        // S5c-X PR5b: land repair-pending (channel-full deferred) journal
        // events BEFORE computing the truncation ceiling — an admission here
        // lifts its clamp below, and a still-pending version holds the WAL
        // segment retained until its repaired event is durably checkpointed.
        crate::tx::clean_horizon::repair_pending_drain::drain_repair_pending(repo).await?;
        let snapshot: Vec<(u64, u64)> = {
            let guard = scc::Guard::new();
            self.pending_unsafe
                .iter(&guard)
                .map(|(k, v)| (*k, *v))
                .collect()
        };
        for (v, delta_max_id_raw) in snapshot {
            let delta_max_id = if delta_max_id_raw == 0 {
                None
            } else {
                Some(delta_max_id_raw)
            };
            if matches!(
                interner_delta_safe_to_truncate(repo, delta_max_id).await,
                Ok(true)
            ) {
                log::debug!(
                    "drain_step: pending-unsafe commit_version {v} is now A5-safe; \
                     removing from the pending set"
                );
                let _ = self.pending_unsafe.remove_sync(&v);
            }
            // Ok(false)/Err: leave it in `pending_unsafe` — still bounds the
            // ceiling below `v`.
        }

        let min_pending: Option<u64> = {
            let guard = scc::Guard::new();
            self.pending_unsafe.iter(&guard).next().map(|(k, _)| *k)
        };
        let ceiling = match min_pending {
            Some(min_v) => min_v.saturating_sub(1).min(durable),
            None => durable,
        };

        // S5c-X PR5b (I2): never let the J-checkpoint or `truncate_below`
        // cross a repair-pending version — the WAL segment holding the still
        // deferred event stays retained until the repaired event is durably
        // checkpointed (`checkpoint_before_truncate` is FIFO after any
        // admitted repaired event); only the test seam lifts this clamp.
        let ceiling = match repo.changefeed().await?.feed.repair_ceiling_clamp() {
            Some(min_repair) => ceiling.min(min_repair.saturating_sub(1)),
            None => ceiling,
        };

        // The undo floor must cover a version before its WAL frame may go, and
        // the marker must cover the floor, or a version below it is reused.
        let undo_floor_stored = if marker_stored {
            self.drop_index_undo(repo, durable).await
        } else {
            self.index_undo.is_empty()
        };
        if !undo_floor_stored {
            return Ok(());
        }

        // F6b — every record with `commit_version <= ceiling` is BOTH
        // durable in `history` AND has its interner delta durably persisted
        // (or has no delta at all), so the sealed WAL segments holding only
        // such records are reclaimable. `has_truncatable` is CHEAP (a
        // lock-held scan of the short sealed list, no I/O) and is USUALLY
        // false: segments are large (`WAL_SEGMENT_MAX_BYTES`), so a sealed
        // segment crosses the ceiling only at a segment boundary, not on
        // every drain pass.
        //
        // ORDER (I1/I2): history-flush BEFORE truncate — `mark_durable`'s
        // write may still sit in the page cache. Before unlinking a sealed
        // segment we `fsync` `history` (narrow seam — `flush_all_history`,
        // NOT `flush_buffers`, which would re-enter `drain_all` and
        // recurse) so a power-loss after the unlink cannot lose the data
        // (I2). Then delete the segments.
        let settled = gate.completion().watermark();
        let checkpoint_ceiling = ceiling.min(settled);
        let wal = repo.repo_wal().await?;
        let _retention_action =
            crate::tx::clean_horizon::retention::enforce_retention(repo, checkpoint_ceiling)
                .await?;
        if marker_stored && wal.has_truncatable(checkpoint_ceiling) {
            // PR2 S5c-X crash seam: BEFORE the clean-horizon checkpoint. A
            // HARD crash here leaves every sealed segment on disk — nothing
            // checkpointed, nothing unlinked.
            crate::tx::commit::maybe_crash("pre_checkpoint", repo).await;
            // PR2 S5c-X: checkpoint the changefeed journal through the
            // ceiling BEFORE any unlink (I2). On failure the counter is
            // bumped inside; skip truncation this pass — the next pass
            // retries.
            if !crate::tx::clean_horizon::checkpoint::checkpoint_before_truncate(repo).await {
                log::warn!(
                    "drain_step: clean-horizon checkpoint failed at ceiling {ceiling}; \
                     truncation deferred to the next pass"
                );
                return Ok(());
            }
            // PR2 S5c-X crash seam: AFTER the checkpoint, BEFORE the
            // history-flush + unlink — recovery must observe the durable J.
            crate::tx::commit::maybe_crash("post_checkpoint", repo).await;
            // F6c crash seam: BEFORE history-flush + unlink. A HARD crash
            // here leaves EVERY sealed segment on disk (nothing unlinked
            // yet) — recovery replays all of them idempotently and loses
            // nothing (the data is also already in `history`).
            crate::tx::commit::maybe_crash("pre_truncate", repo).await;
            repo.flush_all_history().await?;
            #[cfg(any(test, feature = "test-util"))]
            test_seam::before_delete(repo).await;
            let removed = match repo.try_begin_truncate(checkpoint_ceiling) {
                Some(lease) => lease.truncate(Arc::clone(&wal)).await?,
                None => 0,
            };
            #[cfg(any(test, feature = "test-util"))]
            test_seam::record(repo, "truncate");
            // Recheck actual retained bytes after unlink; clear admission refusal only below cap.
            let retention_action =
                crate::tx::clean_horizon::retention::enforce_retention(repo, checkpoint_ceiling)
                    .await?;
            if retention_action == crate::tx::clean_horizon::retention::RetentionAction::Held {
                log::warn!(
                    "drain_step: WAL of repository '{}' stays above wal_retention_max_bytes \
                     while a replica's first load holds the journal (list_journal_holds)",
                    repo.name()
                );
            }
            // F6c crash seam: AFTER a successful truncate. The unlinked
            // segments are durable in `history` (flushed above, I2), so
            // recovery from the survivors is correct and complete.
            crate::tx::commit::maybe_crash("post_truncate", repo).await;
            if removed > 0 {
                log::debug!(
                    "drain_step: truncated {removed} sealed WAL segment(s) below \
                     ceiling {ceiling} (durable {durable}, min_pending_unsafe={min_pending:?})"
                );
            }
        }
        Ok(())
    }
    /// Drop the index undo records of drained versions. False when the floor
    /// that replaces them was not stored.
    async fn drop_index_undo(&self, repo: &RepoCore, durable: u64) -> bool {
        let due: Vec<((u64, u64), Arc<dyn Store>)> = {
            let guard = scc::Guard::new();
            self.index_undo
                .iter(&guard)
                .take_while(|(key, _)| key.0 <= durable)
                .map(|(key, store)| (*key, Arc::clone(store)))
                .collect()
        };
        if due.is_empty() {
            return true;
        }
        let stored = match repo.tx_info_store().await {
            Ok(info) => save_index_undo_floor(&info, durable).await,
            Err(e) => Err(e),
        };
        if let Err(e) = stored {
            log::warn!("drain_step: index undo floor at {durable} not stored: {e}");
            return false;
        }
        // By store, not by table: one created again has another store.
        let mut by_store: TFxMap<usize, (Arc<dyn Store>, Vec<u64>)> = TFxMap::default();
        for ((version, _), store) in &due {
            by_store
                .entry(Arc::as_ptr(store).cast::<()>() as usize)
                .or_insert_with(|| (Arc::clone(store), Vec::new()))
                .1
                .push(*version);
        }
        for (store, versions) in by_store.into_values() {
            // Left over, they are below the floor and go at the next open.
            if let Err(e) = discard_index_undo_all(&store, &versions).await {
                log::debug!("drain_step: index undo records not dropped: {e}");
            }
        }
        for (key, _) in due {
            self.index_undo.remove_sync(&key);
        }
        true
    }
    /// False when the stored marker is behind `durable`.
    async fn persist_drained_marker(
        &self,
        repo: &RepoCore,
        gate: &shamir_tx::RepoTxGate,
        durable: u64,
    ) -> bool {
        if durable <= self.marker_floor() {
            return true;
        }
        #[cfg(any(test, feature = "test-util"))]
        if crate::tx::commit::TEST_POST_WAL_PRE_PUBLISH_HOOK
            .get()
            .is_some_and(|hook| {
                hook.repo_name == repo.name()
                    && hook.fail_orphan_markers.swap(false, Ordering::AcqRel)
            })
        {
            log::warn!("drain_step: injected marker persist failure");
            return false;
        }
        match crate::tx::commit_phases::persist_markers_at(repo, gate, durable).await {
            Ok(()) => true,
            Err(e) => {
                log::warn!(
                    "drain_step: recovery marker persist at {durable} failed: {e}; \
                     truncation waits for the next pass"
                );
                false
            }
        }
    }

    /// Drain until the versions visible at the call are durable or a pass
    /// drains nothing; commits published later are left to later passes.
    /// Waits for an already-running replay pass, but stops at an active commit
    /// or a data-relevant replay failure; a later call retries that tail.
    /// Shutdown callers must quiesce commits first.
    ///
    /// Returns the total number of versions drained across all passes.
    pub async fn drain_all(&self, repo: &RepoCore) -> DbResult<usize> {
        self.drain_all_with_cancel(repo, None).await
    }

    /// Cooperative cancellation only while acquiring the replay lock or
    /// between passes. Never race this entire future against cancellation.
    pub async fn drain_all_with_cancel(
        &self,
        repo: &RepoCore,
        cancel: Option<&CancelHandle>,
    ) -> DbResult<usize> {
        self.drain_passes(repo, cancel, true).await
    }

    /// Test seam: one background-loop drain, which never fsyncs the WAL.
    #[cfg(any(test, feature = "test-util"))]
    #[doc(hidden)]
    pub async fn drain_passive_for_test(&self, repo: &RepoCore) -> DbResult<usize> {
        self.drain_passes(repo, None, false).await
    }

    /// `sync_wal`: an explicit drain fsyncs the WAL where it must; the
    /// background loop drains only what the WAL's own fsync has covered.
    async fn drain_passes(
        &self,
        repo: &RepoCore,
        cancel: Option<&CancelHandle>,
        sync_wal: bool,
    ) -> DbResult<usize> {
        let gate = repo.tx_gate().await?;
        // Fixed at entry: a stream of writes must not keep this call running.
        let target = gate.last_committed().max(gate.orphan_max());
        let mut total = 0usize;
        loop {
            let pass = self.drain_step_with_cancel(repo, cancel, sync_wal).await;
            if cancel.is_some_and(CancelHandle::is_cancelled) {
                return Err(Self::request_cancelled());
            }
            let n = pass?;
            if n == 0 {
                break;
            }
            total += n;
            #[cfg(any(test, feature = "test-util"))]
            self.run_pass_hook().await;
            if gate.durable_watermark() >= target {
                break;
            }
        }
        Ok(total)
    }

    /// [`Self::drain_all_with_cancel`] on its own task, for callers whose
    /// future may be dropped: a replay pass must not stop half way.
    pub async fn drain_all_detached(
        self: Arc<Self>,
        repo: RepoCore,
        cancel: Option<Arc<CancelHandle>>,
    ) -> DbResult<usize> {
        tokio::spawn(async move { self.drain_all_with_cancel(&repo, cancel.as_deref()).await })
            .await
            .map_err(|error| DbError::Internal(format!("drain task failed: {error}")))?
    }

    pub(super) async fn drain_step_with_cancel(
        &self,
        repo: &RepoCore,
        cancel: Option<&CancelHandle>,
        sync_wal: bool,
    ) -> DbResult<usize> {
        let replay_guard = if let Some(cancel) = cancel {
            let _park = cancel.park(WaitState::Lock);
            let guard = tokio::select! {
                biased;
                _ = cancel.wait_cancelled() => return Err(Self::request_cancelled()),
                guard = self.replaying.lock() => guard,
            };
            if cancel.is_cancelled() {
                return Err(Self::request_cancelled());
            }
            guard
        } else {
            self.replaying.lock().await
        };
        // After acquisition, replay may mutate durable state across awaits.
        // Finish this pass before observing another request cancellation.
        let mut promotions = Vec::new();
        let replay = self.replay_locked(repo, sync_wal, &mut promotions).await;
        drop(replay_guard);
        // A later truncation error cannot undo publication. Finish all settled
        // graph work even then, preserving the original replay error. Failed
        // chunks remain unacked for reopen; never retry their durable append.
        for promotion in promotions {
            if let Err(error) = promotion.apply().await {
                // WAL/history settlement already succeeded. The durable vector
                // delta remains unacknowledged for reopen/reconciliation, but
                // a graph-only failure must not fail the whole drain pass.
                log::warn!("orphan vector promotion failed; delta remains pending: {error}");
            }
        }
        replay
    }

    fn request_cancelled() -> DbError {
        DbError::Io(std::io::Error::other(RequestCancelled))
    }

    /// Seed the window from WAL recovery. Only a failed pin is an error: an
    /// unreadable WAL leaves the window empty and `drain_step` re-reads it.
    async fn seed_from_wal(&self, repo: &RepoCore) -> DbResult<()> {
        // Protect the startup recovery snapshot until the window owns it.
        // Release before any drain/checkpoint can attempt truncation.
        let _startup_pin = repo.pin_wal_history(0).await?;
        match repo.repo_wal().await {
            Ok(wal) => match wal.recover().await {
                Ok(entries) => {
                    if let Err(e) = self.seed_startup(repo, entries).await {
                        log::warn!("drainer spawn: seed failed: {e}");
                    }
                }
                Err(e) => log::warn!(
                    "drainer spawn: wal.recover() for seed failed: {e}; window starts empty"
                ),
            },
            Err(e) => {
                log::warn!("drainer spawn: repo_wal() for seed failed: {e}; window starts empty")
            }
        }
        Ok(())
    }

    /// Spawn the background drain loop as a leak-free task (mirrors
    /// `WalGroupCommit::spawn_background_fsync` / `MemBufferStore`'s flusher).
    ///
    /// ## Lifecycle (the hard part)
    ///
    /// `RepoInstance` and its `RepoCore` are `Clone`-of-`Arc`s (every field is
    /// `Arc`-shared; there is NO canonical `Arc<RepoInstance>` to take a `Weak`
    /// from). A task holding an owned `RepoCore` clone of the foreground repo would therefore bump every
    /// inner `Arc` and keep the repo alive forever — a leak for ephemeral
    /// repos (tests create/drop many).
    ///
    /// The fix: `repo` here is the core of a BACKGROUND clone whose `live` token
    /// is `None` (`RepoInstance::clone_for_background`), so it does NOT count toward the
    /// repo's liveness. `live` is a `Weak` of the repo's shared [`LiveToken`]
    /// held STRONGLY only by the real (foreground) repo clones. The
    /// loop parks on the wake/interval, then checks `live.upgrade()`: once the
    /// last foreground clone drops, the strong count hits zero, the upgrade
    /// fails, the loop breaks, and the owned background clone is dropped —
    /// releasing every inner `Arc`. No leak, no cycle (the background clone's
    /// strong ref to the `Drainer` is severed when the loop exits), no
    /// deadlock (the loop only `.await`s I/O + the notify).
    ///
    /// Driven by [`wake`](Self::wake) and the gate's `drain_work` signal, with
    /// an `interval` backstop that backs off while the repository is idle. The single-owner
    /// contract (exactly one task per repo) is the caller's responsibility
    /// (spawn once behind the repo's `OnceCell<Arc<Drainer>>`).
    pub fn spawn(self: &Arc<Self>, repo: RepoCore, live: Weak<LiveToken>, interval: Duration) {
        #[cfg(any(test, feature = "test-util"))]
        if crate::tx::commit::TEST_POST_WAL_PRE_PUBLISH_HOOK
            .get()
            .is_some_and(|hook| hook.repo_name == repo.name())
        {
            return;
        }
        let drainer = Arc::downgrade(self);
        tokio::spawn(async move {
            // Op #2 Stage 1: seed the drainer window from WAL recovery on
            // cold start so the window contains all inflight entries before
            // the first drain_step. Best-effort — if the WAL is unreachable
            // (shouldn't happen on a healthy repo) the loop still runs and
            // drain_step falls back to wal.recover() as before.
            // A failed or panicked seed is retried: this task is the only
            // background drainer the repository gets.
            while live.upgrade().is_some() {
                let Some(this) = drainer.upgrade() else { break };
                match AssertUnwindSafe(this.seed_from_wal(&repo))
                    .catch_unwind()
                    .await
                {
                    Ok(Ok(())) => break,
                    Ok(Err(error)) => log::warn!("drainer spawn: startup pin failed: {error}"),
                    Err(_) => log::error!("drainer spawn: startup seed panicked; retrying"),
                }
                drop(this);
                tokio::time::sleep(interval).await;
            }
            let mut sweep = HistorySweep::deferred();
            let mut journal = JournalRetention::default();
            // Resolves only when the last foreground clone is gone.
            let Some(mut closed) = live.upgrade().map(|token| token.subscribe()) else {
                return;
            };
            let mut drain_work = None;
            // Doubles while there is nothing to do, up to `IDLE_INTERVAL`.
            let mut pause = interval;
            loop {
                // Exit promptly once every foreground repo clone has dropped.
                if live.upgrade().is_none() {
                    break;
                }
                if drain_work.is_none() {
                    drain_work = repo.tx_gate().await.ok().map(|gate| gate.drain_work());
                }
                // Park on the next wake OR the backstop. Upgrade the drainer
                // just to reach its `notify`; drop it before the work so a
                // quiescent system can release it. A publisher stores a permit
                // after publishing, so work published while a pass runs ends
                // the next park at once.
                let woken = match drainer.upgrade() {
                    Some(this) => {
                        tokio::select! {
                            _ = this.notify.notified() => true,
                            _ = async {
                                match &drain_work {
                                    Some(signal) => signal.notified().await,
                                    None => std::future::pending().await,
                                }
                            } => true,
                            _ = closed.changed() => break,
                            _ = tokio::time::sleep(pause) => false,
                        }
                    }
                    None => break,
                };
                // Re-check liveness after the park (the last clone may have
                // dropped while we slept) so we never drain a dead repo.
                if live.upgrade().is_none() {
                    break;
                }
                // Disabled after the open had already started this task.
                #[cfg(any(test, feature = "test-util"))]
                if repo.background_drainer_disabled.load(Ordering::Acquire) {
                    continue;
                }
                if let Some(this) = drainer.upgrade() {
                    this.background_passes.fetch_add(1, Ordering::Relaxed);
                    let mut journal_pending = false;
                    // F-68 (#895) cluster D / task #124 diagnostic
                    // instrumentation: timestamped "tick started"/"tick
                    // finished" pair around this background loop's core
                    // work, per the brief's request to rule out (or
                    // implicate) a concurrently-running reaper/GC task
                    // during `rename_populated_survives_cold_restart`'s
                    // cold-restart cycle. NOT a behavior change — logging
                    // only, no new await point.
                    let tick_started = std::time::Instant::now();
                    log::debug!("drainer background loop: tick started");
                    let pass = this.drain_passes(&repo, None, false);
                    match AssertUnwindSafe(pass).catch_unwind().await {
                        Ok(Ok(_)) => {}
                        Ok(Err(e)) => {
                            log::warn!("drainer background loop: drain_all failed: {e}");
                        }
                        // Replay is idempotent; the next tick takes it up again.
                        Err(_) => log::error!("drainer background loop: a drain pass panicked"),
                    }
                    // Taken: a drain or an online backup is under way.
                    if let Ok(_pass) = this.replaying.try_lock() {
                        sweep.run_slice(&repo).await;
                        // Without a feed or a commit there is no journal.
                        let written = repo.durability_handle().changefeed.get().is_some()
                            || repo
                                .tx_gate()
                                .await
                                .is_ok_and(|gate| gate.last_committed() > 0);
                        if written {
                            let now_ns = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
                            journal_pending = journal.run_slice(&repo, now_ns).await;
                        }
                    }
                    log::debug!(
                        "drainer background loop: tick finished after {:?}",
                        tick_started.elapsed()
                    );
                    // An unresolved WAL ticket changes without a signal, a failed
                    // pass leaves a gap and a deferred journal event waits for
                    // the next pass: all keep the short backstop.
                    let behind = repo.tx_gate().await.is_ok_and(|gate| {
                        gate.durable_watermark() < gate.last_committed().max(gate.orphan_max())
                            || !gate.unresolved_wal_versions().is_empty()
                    }) || repo
                        .durability_handle()
                        .changefeed
                        .get()
                        .is_some_and(|handle| handle.feed.repair_pending_min().is_some());
                    pause = if woken || behind || journal_pending || sweep.has_due() {
                        interval
                    } else {
                        pause.saturating_mul(2).min(IDLE_INTERVAL)
                    };
                } else {
                    break;
                }
            }
        });
    }
}
