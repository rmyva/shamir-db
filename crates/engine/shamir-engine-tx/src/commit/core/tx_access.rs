use super::durability_access::wal_dir_for_repo;
use super::repo_core::RepoCore;
use crate::meta::recovery_marker;
use crate::meta::repl::gate_provenance::with_follower_provenance as provenance_gate;
use crate::repo::index_undo::load_index_undo_floor;
use crate::repo::meta::repo_identity::repo_token;
use crate::repo::RepoWritePermit;
use crate::table::interner_manager::InternerManager;
use crate::tx::commit::pipeline::admission::gate::CommitAdmissionGate;
use crate::tx::preparation::repo_version_provider::RepoVersionProvider;
use futures::StreamExt;
use shamir_collections::TFxSet;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{AtomicBatch, Repo as _, Store};
use shamir_tx::mvcc_store::{is_older_than_those_below, newest_versions_above, NewestVersions};
use shamir_types::core::own_frame::on_heap;
use shamir_types::types::common::THasher;
#[cfg(any(test, feature = "test-util"))]
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

/// How the store of a version log is named, before the name of the table.
const VERSION_LOG_PREFIX: &str = "__history__";

/// Version logs asked at once at an open.
const LOGS_AT_ONCE: usize = 16;

/// Tables that the message of an unclean stop names.
const TABLES_NAMED: usize = 20;

impl RepoCore {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// cancel-safe: yes — `OnceCell::get_or_try_init` semantics. If
    /// cancellation occurs during init, the cell remains uninitialised
    /// and the next caller retries. Returned Arc clone is in-memory.
    ///
    /// Returns the per-repo transaction gate, lazily initialising it on
    /// first call.
    ///
    /// The gate is seeded from durable recovery markers stored under the
    /// repo's `"__tx__"` info store:
    /// - `last_committed_version` from `MetaKey::LastCommittedVersion`
    /// - `next_tx_id` from `MetaKey::NextTxId`
    ///
    /// Recovery marker reads are best-effort — if absent we start from
    /// defaults (`RepoTxGate::fresh()`).
    ///
    /// CRIT-B: the persisted `last_committed_version` marker can lag the
    /// highest `commit_version` of an *inflight* V2 WAL entry — the
    /// commit pipeline stamps `commit_version` in Phase 4 (WAL begin) but
    /// the marker is stored later, by the drain pass. A crash before it
    /// leaves the marker stale (e.g. 7) while a durable inflight entry
    /// carries `commit_version = 10`. Seeding the gate solely from the
    /// marker would let `assign_next_version()` re-issue 8, 9, 10 —
    /// versions the crashed (and about-to-be-recovered) tx already
    /// consumed — violating version monotonicity. We therefore pre-scan
    /// the inflight entries and seed the gate's counter from
    /// `max(marker, max_inflight_commit_version)`. `RepoTxGate::new`
    /// initialises BOTH the monotonic `version_counter` and
    /// `last_committed_version` to this floor, so the next
    /// `assign_next_version()` is strictly greater than every version a
    /// recovered entry will replay at. The scan is the same cheap
    /// `recover()` replay recovery runs and happens once per gate (OnceCell).
    ///
    /// A direct write has no WAL entry, and the marker follows it only with the
    /// next drain pass. After a stop its version stands in the log of its table
    /// alone, so the floor is raised to those as well: such a write was
    /// acknowledged, or was cut off, or its caller knows that its outcome is
    /// not known. Nothing else can stand there above the marker without a WAL
    /// entry: the drain and the replay write a commit only behind its durable
    /// frame, which goes only once the marker covers it, and a follower or a
    /// seed stores the marker before its rows.
    pub async fn tx_gate(&self) -> DbResult<Arc<shamir_tx::RepoTxGate>> {
        let cell = self.horizon.tx_gate_cell();
        if let Some(gate) = cell.get() {
            return Ok(Arc::clone(gate));
        }
        // On the heap: every caller awaits this function, and its future would
        // carry the state of the open on the stack of each of them.
        on_heap(|| cell.get_or_try_init(|| self.open_tx_gate()))
            .await
            .cloned()
    }

    async fn open_tx_gate(&self) -> DbResult<Arc<shamir_tx::RepoTxGate>> {
        let info_store = self.repo.store_get("__tx__").await?;

        let marker = recovery_marker::load_last_committed(&info_store)
            .await?
            .unwrap_or(0);
        let next_tx_id = recovery_marker::load_next_tx_id_snapshot(&info_store)
            .await?
            .unwrap_or(1);

        // Pre-scan inflight V2 entries so the version floor covers
        // any commit_version stamped before its marker was
        // persisted (CRIT-B). A WAL that exists and cannot be read refuses
        // the open with a typed retryable error instead of caching a floor
        // below versions it may hold. A WAL that is not there yet (or whose
        // path cannot be a directory) keeps the old contract: the marker is
        // the floor and the init failure stays retryable at `commit_tx`.
        let inflight = match self.inflight_commit_versions().await {
            Ok(versions) => versions,
            Err(e) if self.wal_dir_may_hold_entries().await => {
                log::error!(
                    "repository '{}' is not opened: its WAL cannot be read: {e}",
                    self.name
                );
                return Err(e);
            }
            Err(_) => TFxSet::default(),
        };
        let max_inflight = inflight.iter().copied().max().unwrap_or(0);
        let checkpoint = self.checkpoint_allocation_floor().await?;
        // A version under the index undo floor must never be issued again.
        let undo_floor = load_index_undo_floor(&info_store).await?;
        let logged = Box::pin(self.newest_logged_version(marker, &inflight)).await?;
        let last_committed = marker
            .max(max_inflight)
            .max(checkpoint)
            .max(undo_floor)
            .max(logged);
        let gate = provenance_gate(last_committed, next_tx_id, &info_store).await?;
        // Best-effort: a WAL-init failure must NOT fail the gate
        // init. The old contract (see commit_wal_init_failure tests)
        // keeps the repo_wal OnceCell uninitialised and retryable —
        // the failure surfaces only at commit_tx's repo_wal() call.
        if let Ok(group) = self.wal_group().await {
            if let Some(coverage) = group.coverage_observer() {
                gate.completion().install_abort_coverage(coverage);
            }
        }
        Ok(gate)
    }

    pub fn tx_metrics(&self) -> &Arc<shamir_tx::TxMetrics> {
        self.horizon.tx_metrics()
    }

    pub fn commit_tail(&self) -> &Arc<crate::tx::CommitTailBarrier> {
        self.horizon.commit_tail()
    }

    /// R2a 1c: the repo's commit admission gate — leader commits wait on
    /// it inside `commit_tx_inner`; follower apply refuses on it at the top
    /// of `apply_replicated_batch`.
    pub fn commit_admission(&self) -> &Arc<CommitAdmissionGate> {
        self.horizon.commit_admission()
    }

    pub fn commit_visibility_wait(&self) -> shamir_query_types::batch::VisibilityWait {
        self.horizon.commit_visibility_wait()
    }

    pub fn initialized_tx_gate(&self) -> Option<&shamir_tx::RepoTxGate> {
        self.horizon.initialized_tx_gate()
    }

    /// Returns the repo's transactional info_store under the
    /// `"__tx__"` namespace.
    ///
    /// Shared with [`tx_gate`](Self::tx_gate) and
    /// [`repo_wal`](Self::repo_wal). The commit pipeline writes
    /// recovery markers (`MetaKey::LastCommittedVersion`,
    /// `MetaKey::NextTxId`) here in Phase 6.5 (see
    /// `crate::tx::commit`) so a clean restart can seed the gate
    /// without scanning every active WAL marker.
    pub async fn tx_info_store(&self) -> DbResult<Arc<dyn Store>> {
        self.repo.store_get("__tx__").await
    }

    /// Highest `commit_version` across all durable inflight V2 WAL
    /// entries, or `0` if there are none. Used to seed the tx gate's
    /// version floor (CRIT-B) so recovered commit versions are never
    /// re-issued.
    pub(crate) async fn max_inflight_commit_version(&self) -> DbResult<u64> {
        let versions = self.inflight_commit_versions().await?;
        Ok(versions.into_iter().max().unwrap_or(0))
    }

    /// Whether the WAL directory of this repository is there and may hold
    /// entries. A path that is missing or is not a directory cannot; a path
    /// that cannot be inspected is treated as present, so the error is kept.
    async fn wal_dir_may_hold_entries(&self) -> bool {
        let Some(dir) = &self.durability_handle.wal_dir else {
            return false;
        };
        match tokio::fs::metadata(wal_dir_for_repo(dir)).await {
            Ok(meta) => meta.is_dir(),
            Err(io_err) => io_err.kind() != std::io::ErrorKind::NotFound,
        }
    }

    async fn inflight_commit_versions(&self) -> DbResult<TFxSet<u64>> {
        #[cfg(any(test, feature = "test-util"))]
        if self
            .inflight_scan_failures
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(DbError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "injected WAL inflight scan failure",
            )));
        }
        let wal = self.repo_wal().await?;
        let entries = wal.recover().await?;
        Ok(entries.iter().map(|e| e.commit_version).collect())
    }

    /// The highest version above `marker` that a version log of the repository
    /// holds, 0 if none does. Asks every log there is, also of a table nobody
    /// has opened or that is dropped and not yet removed: no number that one of
    /// them holds is given twice. One seek for each log, no row is read.
    ///
    /// A log that cannot be read refuses the open: what it holds would be hidden
    /// and its numbers given again.
    async fn newest_logged_version(&self, marker: u64, inflight: &TFxSet<u64>) -> DbResult<u64> {
        let stores = self.repo.stores_list().await?;
        let mut logs = futures::stream::iter(
            stores
                .into_iter()
                .filter(|store| store.starts_with(VERSION_LOG_PREFIX))
                .map(|name| async move {
                    let newest = self.newest_in_log(&name, marker, inflight).await;
                    (name, newest)
                }),
        )
        .buffer_unordered(LOGS_AT_ONCE);
        let mut highest = 0;
        let (mut direct, mut hidden) = (TFxSet::default(), TFxSet::default());
        while let Some((name, log)) = logs.next().await {
            let log = log.inspect_err(|e| {
                log::error!(
                    "repository '{}' is not opened: its version log '{name}' cannot be read: {e}",
                    self.name
                );
            });
            let Some((newest, old)) = log? else {
                continue;
            };
            highest = highest.max(newest.highest);
            if old {
                hidden.insert(name.clone());
            }
            if newest.unjournaled.is_some() {
                direct.insert(name);
            }
        }
        self.report_direct_writes(marker, &direct, &hidden);
        Ok(highest)
    }

    /// What one version log holds above `marker`, and whether its newest direct
    /// write is older than what stands below it.
    async fn newest_in_log(
        &self,
        name: &str,
        marker: u64,
        inflight: &TFxSet<u64>,
    ) -> DbResult<Option<(NewestVersions, bool)>> {
        let Some(log) = self.repo.store_get_existing(name).await? else {
            return Ok(None);
        };
        let known = |version| inflight.contains(&version);
        let Some(newest) = newest_versions_above(log.as_ref(), marker, known).await? else {
            return Ok(None);
        };
        let old = match newest.unjournaled {
            Some(direct) => is_older_than_those_below(log.as_ref(), direct, marker).await?,
            None => false,
        };
        Ok(Some((newest, old)))
    }

    /// Once for an open, and for one stop: the marker covers these writes
    /// before the open is done. `hidden`: logs with one that is older than what
    /// stands below it, see `is_older_than_those_below`.
    fn report_direct_writes(&self, marker: u64, direct: &TFxSet<String>, hidden: &TFxSet<String>) {
        if let Some(tables) = self.tables_of(direct) {
            log::warn!(
                "repository '{}' was not stopped cleanly: the tables {tables} hold writes made \
                 outside a transaction after version {marker}. They are kept. One that was cut \
                 off half way is visible, and its index entries can be wrong: run `repair` on \
                 these tables",
                self.name,
            );
        }
        if let Some(tables) = self.tables_of(hidden) {
            log::warn!(
                "repository '{}': some of these writes in {tables} are older than others with a \
                 lower version. An earlier build hid them after a stop and gave their versions \
                 again. They are visible now and can stand in place of a newer value",
                self.name,
            );
        }
    }

    /// The tables these version logs belong to, for a message.
    fn tables_of(&self, logs: &TFxSet<String>) -> Option<String> {
        if logs.is_empty() {
            return None;
        }
        let mut tables = self.list_table_names();
        tables.retain(|table| {
            self.mapped_table_store_names(table)
                .is_some_and(|(_, _, log)| logs.contains(&log))
        });
        if tables.is_empty() {
            return None;
        }
        tables.sort_unstable();
        let more = tables.len().saturating_sub(TABLES_NAMED);
        tables.truncate(TABLES_NAMED);
        Some(match more {
            0 => format!("{tables:?}"),
            more => format!("{tables:?} and {more} more"),
        })
    }

    /// Audit §1.7: mutex guarding the recovery-marker disk write. See the
    /// field doc on `RepoInstance::marker_write_mutex` for why this exists.
    pub fn marker_write_mutex(&self) -> &Arc<tokio::sync::Mutex<()>> {
        &self.durability_handle.marker_write_mutex
    }

    /// cancel-safe: yes — bumps a tx-start counter (atomic), opens a
    /// snapshot (single scc insert under the hood) and returns. If the
    /// caller is dropped mid-await before receiving the guard, the
    /// stack-local guard is dropped which removes the snapshot from the
    /// active set. The only persistent footprint is an atomic counter
    /// increment in `tx_metrics`; tx-ids/version-counters drift safely
    /// (monotonic, no reuse).
    ///
    /// Open a fresh transaction on this repo.
    ///
    /// Returns a `(TxContext, SnapshotGuard)` pair. The guard's lifetime
    /// must extend at least until the commit future is done or dropped (or
    /// drop = rollback) — drop removes the snapshot from the active set so GC
    /// can reclaim versions older than `min_alive`. A commit that goes on
    /// after its future was dropped holds the snapshot itself.
    ///
    /// `repo_id` in the TxContext is populated via `repo_token`.
    pub async fn begin_tx(
        &self,
        isolation: shamir_tx::IsolationLevel,
    ) -> DbResult<(shamir_tx::TxContext, shamir_tx::SnapshotGuard)> {
        self.horizon.tx_metrics().on_tx_start();
        let gate = self.tx_gate().await?;
        // Open the snapshot BEFORE constructing TxContext, which carries its
        // version.
        let guard = if isolation == shamir_tx::IsolationLevel::Serializable {
            gate.open_snapshot_serializable().await
        } else {
            gate.open_snapshot().await
        };
        let snapshot_version = guard.version();
        let tx_id = gate.fresh_tx_id();
        let mut tx =
            shamir_tx::TxContext::new(tx_id, repo_token(&self.name), snapshot_version, isolation);
        // B4: bind the tx to THIS repo's per-table MVCC map so a failing
        // direct COMMIT can release its Level-3 locks through the original
        // stores even after a rename (the map is Arc-shared across a
        // rename; a re-created repo gets a fresh map and fails the check).
        tx.set_lock_stores(Arc::clone(self.catalog.mvcc_map_for_commit_pipeline()));

        // FG-7: attach the version provider UNCONDITIONALLY (every isolation
        // level), not just Serializable. `pre_commit_locked_validate`'s new
        // Phase CAS needs `version_of` for `expected_version` re-validation
        // at commit regardless of isolation — a Snapshot tx with no CAS
        // checks pays only a thin `Arc` construction + clone, no behavior
        // change to Phase 2 (still gated on `isolation == Serializable`).
        let provider = std::sync::Arc::new(RepoVersionProvider {
            per_table_mvcc: Arc::clone(self.catalog.mvcc_map_for_commit_pipeline()),
        });
        tx.set_version_provider(provider);

        Ok((tx, guard))
    }

    /// Begin a repository-wide atomic batch over named stores (PR6b-2).
    /// The permit is the admitted-API capability: callers must already hold
    /// a `RepoWritePermit` from this repo's write domain; there is NO second
    /// admission mechanism here.
    pub(crate) async fn begin_repo_atomic_batch(
        &self,
        permit: &RepoWritePermit,
    ) -> DbResult<Box<dyn AtomicBatch>> {
        self.durability_handle
            .write_domain
            .debug_check_permit(permit);
        self.repo.begin_atomic_batch().await
    }

    /// Backend capability for the S5c-X PR6b-2 receipt apply protocol.
    pub(crate) fn storage_supports_atomic_batch(&self) -> bool {
        self.repo.supports_atomic_batch()
    }

    /// Per-table MvccStore map used by the commit pipeline to route
    /// data writes through version-aware storage.
    pub fn per_table_mvcc(&self) -> &Arc<scc::HashMap<u64, Arc<shamir_tx::MvccStore>, THasher>> {
        self.catalog.mvcc_map_for_commit_pipeline()
    }

    /// cancel-safe: yes — `OnceCell::get_or_try_init` semantics. If
    /// cancellation occurs during init the cell stays empty and the next
    /// caller retries. Returned manager is a cheap clone (all internal Arcs
    /// are shared).
    ///
    /// The per-repo [`InternerManager`] (Stage I — moved from per-table to
    /// per-repo ownership). Backed by the dedicated `"__interner__"` store,
    /// distinct from `"__tx__"` (recovery markers) so the two durability
    /// streams — chunked interner deltas vs. last-committed/next-tx markers —
    /// never collide. Built once on first access; every
    /// [`TableManager`](crate::table::TableManager) shares this one manager
    /// via `with_interner`, so a field name resolves to ONE id across all
    /// tables in the repo. V2 WAL recovery resolves this single interner
    /// instead of a per-table one (Stage I keystone).
    pub async fn repo_interner(&self) -> DbResult<InternerManager> {
        self.catalog
            .repo_interner_or_try_init(|| async {
                let store: Arc<dyn Store> = self.repo.store_get("__interner__").await?;
                Ok::<InternerManager, DbError>(InternerManager::new_labeled(
                    store,
                    self.name().to_string(),
                ))
            })
            .await
    }

    /// D2 P1d-2b: produce a BACKGROUND clone for the drain task to own.
    /// Identical to a plain [`Clone`] except `live_weak` is dead (the task
    /// does not count toward repo liveness) and `worker_lifecycle = None`
    /// (the task does not retain foreground lifecycle ownership).
    /// See [`Drainer::spawn`](crate::tx::drainer::Drainer::spawn).
    fn clone_for_background(&self) -> Self {
        let mut bg = self.clone();
        bg.live_weak = Weak::new();
        // Background handles own only drainer resources, never foreground
        // lifecycle ownership.
        bg.worker_lifecycle = None;
        bg
    }

    /// D2 P1d-2b: the repo's background drainer, spawned once (single-owner).
    ///
    /// First call lazily creates the [`Drainer`](crate::tx::drainer::Drainer)
    /// and starts its background loop (a leak-free task owning a
    /// `clone_for_background` of this core plus a `Weak<()>` of the repo's
    /// liveness token). Subsequent calls (from any foreground clone) return
    /// the same `Arc<Drainer>` via the shared `OnceLock`. The commit path
    /// calls `repo.drainer().wake()` after publishing a version to nudge
    /// the loop.
    pub fn drainer(&self) -> Arc<crate::tx::drainer::Drainer> {
        #[cfg(any(test, feature = "test-util"))]
        if self
            .background_drainer_disabled
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Arc::clone(
                self.horizon
                    .drainer_cell()
                    .get_or_init(|| Arc::new(crate::tx::drainer::Drainer::new())),
            );
        }

        Arc::clone(self.horizon.drainer_cell().get_or_init(|| {
            let drainer = Arc::new(crate::tx::drainer::Drainer::new());
            // 50 ms backstop while there is work; the loop backs off when idle.
            const DRAIN_INTERVAL_MS: u64 = 50;
            // A background core asking for the drainer (shouldn't happen on
            // the commit path) carries a dead weak, so the loop exits at once.
            drainer.spawn(
                self.clone_for_background(),
                self.live_weak.clone(),
                std::time::Duration::from_millis(DRAIN_INTERVAL_MS),
            );
            drainer
        }))
    }
}
