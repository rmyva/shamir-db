//! Parallel record load. The artifact is read serially — one `DumpReader`
//! pass over the verified input, frames in dump order — and its record items
//! are demultiplexed to a FIXED pool of loader workers over bounded chunk
//! channels (there is no tunables mechanism for the worker count, so the
//! parallelism is fixed constants, see task #2201). Each repository is
//! assigned to exactly one worker at first sight and all of its chunks are
//! sent to that worker in dump order; a worker consumes its queue FIFO, so a
//! repository's records are always loaded by one task, sequentially, in dump
//! order. Each worker runs the exact serial per-repo path
//! ([`super::record::load_record`] plus the tail commit) over per-repo
//! `LoadCaches`, so the transaction, interner and duplicate/order invariants
//! of one repository are unchanged. The at-most-[`CHUNKS_IN_FLIGHT`] chunk
//! run-ahead per repository (of [`CHUNK_RECORDS`] records / [`CHUNK_BYTES`])
//! is ENFORCED with an owned semaphore permit that travels inside each
//! chunk and is released when the worker finishes (or loses) the chunk; the
//! demultiplexer acquires a permit before every send. Aggregate producer
//! buffers are additionally bounded by [`MAX_UNSENT_BYTES`]. When the dump
//! goes on to another repository, the rest of the previous one is sent and its
//! worker commits it before it opens the next, so each worker has at most one
//! open transaction however many repositories the dump has. Any worker
//! failure (or the injected test fault) stops the demultiplexer,
//! joins every worker and fails the whole import — nothing is published, the
//! driver discards the stage.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};

use shamir_db::engine::db_instance::db_instance::DbInstance;
use shamir_db::engine::table::InternerManager;
use shamir_db::ShamirDb;
use shamir_sync::backup::open_source_file;
use shamir_sync::replication_seed::{DumpReader, LogicalValue, PortableItem, RecordItem};
use tokio::sync::mpsc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::super::error::LogicalImportError;
use super::super::reader::CancelledRead;
use super::record;

/// Records per channel chunk handed to a repository worker.
const CHUNK_RECORDS: usize = 256;

/// Projected byte budget per channel chunk (keys + value sizes).
const CHUNK_BYTES: usize = 4 * 1024 * 1024;

/// Four chunk-equivalents bound the aggregate unsent producer buffers while
/// leaving slack to batch remainders from the fixed worker pool.
const MAX_UNSENT_BYTES: usize = 4 * CHUNK_BYTES;

/// Channel chunks a repository may hold unprocessed at its worker. The
/// demultiplexer acquires one of the repository's [`CHUNKS_IN_FLIGHT`]
/// permits before sending a chunk; the worker releases the permit by dropping
/// the finished chunk, so no repository can occupy more queue slots than
/// this — and a dead worker releases its permits by task teardown, so the
/// bound can never deadlock the demultiplexer.
const CHUNKS_IN_FLIGHT: usize = 2;

/// Fixed upper bound on the number of live loader tasks. The previous design
/// spawned one long-lived Tokio worker per repository, so the task count —
/// and with it the worst-case concurrent engine write load — grew with the
/// artifact's repository count even though each channel was bounded. This
/// cap bounds the actual worker count; repositories are distributed over the
/// pool (a worker may own several repositories, but a repository is never
/// split across workers, which is what keeps its chunk order serial).
const MAX_LOADER_WORKERS: usize = 4;

/// Capacity of each worker's inbound chunk queue: enough slack that a
/// worker owning several repositories can hold one full run-ahead per
/// repository without the demultiplexer starving the other workers. The
/// per-repository bound is [`CHUNKS_IN_FLIGHT`]; a worker owning many
/// repositories may transiently fill the whole queue.
const WORKER_QUEUE_CHUNKS: usize = MAX_LOADER_WORKERS * CHUNKS_IN_FLIGHT;

/// Per-run regression counters of the demultiplexer, threaded through the
/// attempt so tests can assert flush behaviour of one actual import without
/// process-global state. Production never reads them.
#[cfg(test)]
#[derive(Default)]
pub(super) struct RunCounters {
    /// Peak length of the active-name list during the run.
    pub(super) active_names_peak: AtomicU64,
    /// Non-empty buffers visited by shared-budget flushes.
    pub(super) flush_visits: AtomicU64,
    /// Peak live chunks of one repository during the run, counted by the
    /// independent per-repository lifecycle counters (never from the
    /// run-ahead semaphore, which cannot see a released permit held by a
    /// still-processing chunk).
    pub(super) in_flight_peak: AtomicU64,
    /// Peak number of transactions one worker held open after a chunk.
    pub(super) worker_txs_peak: std::sync::Arc<AtomicU64>,
    /// Chunks actually sent into a closed worker queue.
    pub(super) closed_sends: AtomicU64,
    /// `(projected bytes, row count)` of every chunk actually dispatched,
    /// in dispatch order.
    pub(super) chunk_trace: std::sync::Mutex<Vec<(usize, usize)>>,
}

#[cfg(not(test))]
#[derive(Default)]
pub(super) struct RunCounters {}

/// Names of the repositories whose producer buffer currently holds records:
/// at most one entry per repository, and the entry is removed as soon as the
/// buffer is sent, so the list is bounded by the repository count — never by
/// the number of blocks already sent.
#[derive(Default)]
pub(super) struct ActiveNames {
    names: BTreeSet<String>,
}

impl ActiveNames {
    pub(super) fn mark(&mut self, repository: &str) {
        self.names.insert(repository.to_owned());
    }

    pub(super) fn clear(&mut self, repository: &str) {
        self.names.remove(repository);
    }

    pub(super) fn take(&mut self) -> BTreeSet<String> {
        std::mem::take(&mut self.names)
    }
}

#[cfg(test)]
impl ActiveNames {
    pub(super) fn for_test() -> Self {
        Self::default()
    }

    pub(super) fn len(&self) -> usize {
        self.names.len()
    }

    pub(super) fn contains(&self, repository: &str) -> bool {
        self.names.contains(repository)
    }
}

/// Aggregated counters of one parallel record-load attempt.
pub(super) struct ParallelLoad {
    pub(super) records: u64,
    pub(super) interners: BTreeMap<String, InternerManager>,
    pub(super) tx_commits: u64,
    pub(super) peak_staged_bytes: u64,
    pub(super) peak_unsent_bytes: u64,
}

/// One worker-bound chunk of a single repository's record stream. Each item
/// carries its GLOBAL artifact position (1-based ordinal over all record
/// items of the dump), so a worker's typed refusal reports where in the
/// whole artifact the record sits, not where it sits inside one worker. The
/// permit is the chunk's slot of the repository's run-ahead bound; dropping
/// the chunk releases it. The test-only lifecycle guard is declared BEFORE
/// the permit so the counted slot drops first, and it counts the chunk from
/// its dispatch until the worker drops it — including every early return.
struct Chunk {
    repository: String,
    items: Vec<(u64, RecordItem)>,
    #[cfg(test)]
    _lifecycle: ChunkGuard,
    _permit: OwnedSemaphorePermit,
}

/// Per-repository outbound chunk accumulator.
struct RepoChannel {
    /// Index into the fixed worker pool; fixed at first sight of the repo.
    worker: usize,
    pending: Vec<(u64, RecordItem)>,
    pending_bytes: usize,
    /// Run-ahead slots of the repository: one acquired per sent chunk.
    permits: std::sync::Arc<Semaphore>,
    /// Test-only per-repository live-chunk counter driving the independent
    /// in-flight peak; production never touches it.
    #[cfg(test)]
    lifecycle: std::sync::Arc<AtomicU64>,
}

/// Read the artifact serially, demultiplex the record items to the fixed
/// worker pool, and join every worker before returning. The first worker
/// failure (or the injected test fault, or cancellation) fails the load
/// after all workers have been joined, so no worker outlives the attempt
/// and the stage discard can never race a live loader.
pub(super) async fn run(
    home: &ShamirDb,
    db_name: &str,
    artifact: &Path,
    cancel: &CancellationToken,
    cap_bytes: u64,
    fault: Option<String>,
) -> Result<ParallelLoad, LogicalImportError> {
    // The `record_load` phase line (start captured by the register, end
    // printed with the outcome and counters) belongs to the stage driver
    // (`stage_load::load_records`); printing it here too duplicated the
    // line and released the active-phase register mid-phase.
    run_inner(
        home,
        db_name,
        artifact,
        cancel,
        cap_bytes,
        fault,
        &RunCounters::default(),
    )
    .await
}

#[cfg(test)]
pub(super) async fn run_inner_for_test(
    home: &ShamirDb,
    db_name: &str,
    artifact: &Path,
    cancel: &CancellationToken,
    cap_bytes: u64,
    fault: Option<String>,
    counters: &RunCounters,
) -> Result<ParallelLoad, LogicalImportError> {
    run_inner(home, db_name, artifact, cancel, cap_bytes, fault, counters).await
}

#[cfg(test)]
pub(super) const fn max_unsent_bytes_for_test() -> usize {
    MAX_UNSENT_BYTES
}

#[cfg(test)]
pub(super) const fn chunks_in_flight_for_test() -> usize {
    CHUNKS_IN_FLIGHT
}

async fn run_inner(
    home: &ShamirDb,
    db_name: &str,
    artifact: &Path,
    cancel: &CancellationToken,
    cap_bytes: u64,
    fault: Option<String>,
    counters: &RunCounters,
) -> Result<ParallelLoad, LogicalImportError> {
    if cancel.is_cancelled() {
        return Err(LogicalImportError::Cancelled);
    }
    let db = home
        .get_db(db_name)
        .ok_or_else(|| record::load("database disappeared during load".to_string()))?;
    let file = open_source_file(artifact)?;
    let mut reader = DumpReader::new(CancelledRead::new(file, cancel.clone()))
        .map_err(|e| record::artifact_err(e, cancel))?;
    // The fixed pool: spawned up front, joined before this function returns
    // on every path, so no loader outlives the attempt.
    let mut channels: BTreeMap<String, RepoChannel> = BTreeMap::new();
    let mut worker_txs = Vec::new();
    let mut handles: Vec<JoinHandle<Result<BTreeMap<String, RepoLoad>, LogicalImportError>>> =
        Vec::new();
    for _ in 0..MAX_LOADER_WORKERS {
        let (tx, rx) = mpsc::channel::<Chunk>(WORKER_QUEUE_CHUNKS);
        worker_txs.push(tx);
        #[cfg(test)]
        let worker_txs_peak = std::sync::Arc::clone(&counters.worker_txs_peak);
        handles.push(tokio::spawn(loader_worker(
            rx,
            db.clone(),
            cap_bytes,
            cancel.clone(),
            fault.clone(),
            #[cfg(test)]
            worker_txs_peak,
        )));
    }
    let mut outcome = DemuxOutcome::default();
    let mut unsent_bytes = 0usize;
    let mut active = ActiveNames::default();
    let mut peak_unsent_bytes = 0u64;
    let mut position = 0u64;
    let mut previous_repository: Option<String> = None;
    // Scoped so the demultiplexer's borrows end before the queues close.
    {
        let mut demux = Demux {
            worker_txs: &worker_txs,
            cancel,
            _counters: counters,
        };
        loop {
            let item = match reader
                .next_item()
                .map_err(|e| record::artifact_err(e, cancel))
            {
                Ok(item) => item,
                Err(error) => {
                    outcome.failure.get_or_insert(error);
                    break;
                }
            };
            let Some(item) = item else {
                break;
            };
            let PortableItem::Record(item) = item else {
                continue;
            };
            position += 1;
            let repo = item.repository.clone();
            let item_bytes = record_item_bytes(&item);
            // Projected AGGREGATE budget, enforced BEFORE the row joins any
            // buffer: flush every non-empty active buffer first. Each listed
            // repository became non-empty by receiving a record, so the flush
            // work is amortized O(1) per record; no stale (already sent) name
            // is revisited because sent buffers leave the active list.
            // The same flush ends a repository when the next one begins.
            let switching = previous_repository
                .as_deref()
                .is_some_and(|previous| previous != repo);
            if switching || unsent_bytes.saturating_add(item_bytes) > MAX_UNSENT_BYTES {
                flush_active(
                    &mut demux,
                    &mut active,
                    &mut channels,
                    &mut unsent_bytes,
                    &mut outcome,
                    counters,
                )
                .await;
                if outcome.stopped() {
                    break;
                }
            }
            if switching || previous_repository.is_none() {
                previous_repository = Some(repo.clone());
            }
            let worker = channels
                .get(&repo)
                .map_or(channels.len() % MAX_LOADER_WORKERS, |slot| slot.worker);
            let slot = channels.entry(repo.clone()).or_insert_with(|| RepoChannel {
                worker,
                pending: Vec::new(),
                pending_bytes: 0,
                permits: std::sync::Arc::new(Semaphore::new(CHUNKS_IN_FLIGHT)),
                #[cfg(test)]
                lifecycle: std::sync::Arc::new(AtomicU64::new(0)),
            });
            // Preflush BEFORE the projected byte threshold: the buffer leaves
            // as a full chunk and the incoming row starts a fresh one, so a
            // single oversized row forms its own chunk directly and valid
            // (sub-chunk) inputs are never split or refused.
            if !slot.pending.is_empty()
                && slot.pending_bytes.saturating_add(item_bytes) > CHUNK_BYTES
            {
                demux
                    .send(&repo, slot, &mut unsent_bytes, &mut outcome)
                    .await;
                if outcome.stopped() {
                    break;
                }
            }
            if slot.pending.is_empty() {
                active.mark(&repo);
                #[cfg(test)]
                counters
                    .active_names_peak
                    .fetch_max(active.names.len() as u64, Ordering::Relaxed);
            }
            slot.pending.push((position, item));
            slot.pending_bytes = slot.pending_bytes.saturating_add(item_bytes);
            unsent_bytes = unsent_bytes.saturating_add(item_bytes);
            peak_unsent_bytes =
                peak_unsent_bytes.max(u64::try_from(unsent_bytes).unwrap_or(u64::MAX));
            if slot.pending.len() >= CHUNK_RECORDS || slot.pending_bytes >= CHUNK_BYTES {
                demux
                    .send(&repo, slot, &mut unsent_bytes, &mut outcome)
                    .await;
                if outcome.stopped() {
                    break;
                }
                active.clear(&repo);
            }
            // Backstop: the pre-add flush above should have kept the
            // aggregate under budget; only an exempt oversized row held
            // unsent can still cross it here.
            if unsent_bytes > MAX_UNSENT_BYTES {
                flush_active(
                    &mut demux,
                    &mut active,
                    &mut channels,
                    &mut unsent_bytes,
                    &mut outcome,
                    counters,
                )
                .await;
            }
            if outcome.stopped() {
                break;
            }
        }
        // Flush every repository's final (sub-threshold) chunk, then close
        // the worker queues (the workers finish their tails) and join all of
        // them so no loader outlives the attempt even on the failure path.
        if !outcome.stopped() {
            let pending_repositories: Vec<String> = channels
                .iter()
                .filter(|(_, slot)| !slot.pending.is_empty())
                .map(|(repo, _)| repo.clone())
                .collect();
            for repo in pending_repositories {
                let slot = channels
                    .get_mut(&repo)
                    .expect("pending repository remains present");
                demux
                    .send(&repo, slot, &mut unsent_bytes, &mut outcome)
                    .await;
                if outcome.stopped() {
                    break;
                }
            }
        }
    }
    drop(channels);
    drop(worker_txs);
    let mut totals = Totals::default();
    let mut worker_failure: Option<LogicalImportError> = None;
    for handle in handles {
        match handle.await {
            Ok(Ok(loads)) => {
                for (_, load) in loads {
                    totals.merge(load);
                }
            }
            Ok(Err(error)) => {
                worker_failure.get_or_insert(error);
            }
            Err(join) => {
                worker_failure.get_or_insert(record::load(format!("loader task failed: {join}")));
            }
        }
    }
    if outcome.failure.is_none() {
        // Worker failures take precedence over the demultiplexer's
        // closed-queue observation, which only says that a loader stopped,
        // not why.
        let queue_closed = outcome.queue_closed.take();
        outcome.failure = worker_failure.or_else(|| queue_closed.map(record::load));
    }
    if let Some(error) = outcome.failure {
        return Err(error);
    }
    Ok(ParallelLoad {
        records: totals.records,
        interners: totals.interners,
        tx_commits: totals.tx_commits,
        peak_staged_bytes: totals.peak_staged_bytes,
        peak_unsent_bytes,
    })
}

/// The demultiplexer's loop-exit observations. A reader error (or
/// cancellation) is terminal; a closed queue only says that a loader
/// stopped, and is subordinated to the worker failure found at join.
#[derive(Default)]
struct DemuxOutcome {
    failure: Option<LogicalImportError>,
    queue_closed: Option<String>,
}

impl DemuxOutcome {
    fn stopped(&self) -> bool {
        self.failure.is_some() || self.queue_closed.is_some()
    }
}

/// The demultiplexer's send side: enforce the per-repository run-ahead bound,
/// then send the buffer as one chunk.
struct Demux<'a> {
    worker_txs: &'a [mpsc::Sender<Chunk>],
    cancel: &'a CancellationToken,
    _counters: &'a RunCounters,
}

impl Demux<'_> {
    /// Send the buffer as one chunk. Acquires one of the repository's
    /// [`CHUNKS_IN_FLIGHT`] run-ahead permits first; the permit travels
    /// inside the chunk and is released when the worker finishes it, so the
    /// wait always progresses — a dead worker releases its permits by task
    /// teardown, and a worker always drains its own queue.
    async fn send(
        &mut self,
        repository: &str,
        slot: &mut RepoChannel,
        unsent_bytes: &mut usize,
        outcome: &mut DemuxOutcome,
    ) -> bool {
        let permit = tokio::select! {
            _ = self.cancel.cancelled() => {
                outcome.failure.get_or_insert(LogicalImportError::Cancelled);
                return false;
            }
            // The semaphore is never closed, so this can only resolve with a
            // permit or keep waiting.
            permit = std::sync::Arc::clone(&slot.permits).acquire_owned() => {
                match permit {
                    Ok(permit) => permit,
                    Err(_) => {
                        outcome.failure.get_or_insert(record::load(
                            "record loader run-ahead permits closed".into(),
                        ));
                        return false;
                    }
                }
            }
        };
        // Dispatch: the lifecycle guard counts this chunk from here until
        // the worker drops it — including every early return — and feeds
        // the per-run peak. It is independent of the semaphore above, so a
        // released permit under a still-processing chunk stays counted.
        #[cfg(test)]
        let lifecycle = ChunkGuard::acquire(&slot.lifecycle, self._counters);
        let chunk_bytes = slot.pending_bytes;
        #[cfg(test)]
        let chunk_rows = slot.pending.len();
        let chunk = std::mem::take(&mut slot.pending);
        slot.pending_bytes = 0;
        // A full worker queue only backpressures the demultiplexer — the
        // worker keeps draining its own queue, so this await cannot deadlock.
        match self.worker_txs[slot.worker]
            .send(Chunk {
                repository: repository.to_owned(),
                items: chunk,
                #[cfg(test)]
                _lifecycle: lifecycle,
                _permit: permit,
            })
            .await
        {
            Ok(()) => {
                *unsent_bytes = unsent_bytes.saturating_sub(chunk_bytes);
                #[cfg(test)]
                self._counters
                    .chunk_trace
                    .lock()
                    .expect("chunk trace poisoned")
                    .push((chunk_bytes, chunk_rows));
                true
            }
            Err(_) => {
                // The undeliverable chunk is dropped here, releasing the
                // lifecycle guard and the run-ahead permit with it.
                #[cfg(test)]
                self._counters.closed_sends.fetch_add(1, Ordering::Relaxed);
                outcome.queue_closed.get_or_insert(format!(
                    "record loader for '{repository}' stopped accepting chunks"
                ));
                false
            }
        }
    }
}

/// Test-only RAII guard carried inside a [`Chunk`]: it holds one unit of the
/// repository's independent live-chunk counter from dispatch until the
/// chunk is dropped by the worker (or by a failed send), whatever the
/// worker's control flow. Declared before the permit field so it drops
/// first. Never compiled into production.
#[cfg(test)]
struct ChunkGuard {
    live: std::sync::Arc<AtomicU64>,
}

#[cfg(test)]
impl ChunkGuard {
    fn acquire(live: &std::sync::Arc<AtomicU64>, counters: &RunCounters) -> Self {
        let now = live.fetch_add(1, Ordering::Relaxed) + 1;
        counters.in_flight_peak.fetch_max(now, Ordering::Relaxed);
        Self {
            live: std::sync::Arc::clone(live),
        }
    }
}

#[cfg(test)]
impl Drop for ChunkGuard {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Flush every non-empty active buffer once, under the demultiplexer's
/// in-flight bound. Shared by the pre-add aggregate-budget flush and its
/// backstop; each listed repository became non-empty by receiving a record,
/// so the work is amortized O(1) per record, and no stale (already sent)
/// name is revisited because sent buffers leave the active list.
async fn flush_active(
    demux: &mut Demux<'_>,
    active: &mut ActiveNames,
    channels: &mut BTreeMap<String, RepoChannel>,
    unsent_bytes: &mut usize,
    outcome: &mut DemuxOutcome,
    _counters: &RunCounters,
) {
    let mut remaining = Vec::new();
    for target in active.take() {
        let Some(slot) = channels.get_mut(&target) else {
            continue;
        };
        if slot.pending.is_empty() {
            continue;
        }
        #[cfg(test)]
        _counters.flush_visits.fetch_add(1, Ordering::Relaxed);
        if !demux.send(&target, slot, unsent_bytes, outcome).await {
            remaining.push(target);
        }
        if outcome.stopped() {
            break;
        }
    }
    for name in remaining {
        active.mark(&name);
    }
}

/// One repository's completed load: its interner (final persist runs in the
/// stage driver) and its counters.
struct RepoLoad {
    interners: BTreeMap<String, InternerManager>,
    records: u64,
    tx_commits: u64,
    peak_staged_bytes: u64,
}

/// Projected bytes occupied by a record before its worker receives the
/// chunk, including key, repository/table names and fixed record overhead.
fn record_item_bytes(item: &RecordItem) -> usize {
    64usize
        .saturating_add(item.raw_key.len())
        .saturating_add(item.repository.len())
        .saturating_add(item.table.len())
        .saturating_add(logical_value_bytes(&item.value))
}

/// Rough byte size of a logical value, including nested container lengths.
fn logical_value_bytes(value: &LogicalValue) -> usize {
    const VALUE_OVERHEAD: usize = 16;
    match value {
        LogicalValue::Null => VALUE_OVERHEAD,
        LogicalValue::Bool(_) => VALUE_OVERHEAD.saturating_add(1),
        LogicalValue::Int(_) | LogicalValue::F64(_) => VALUE_OVERHEAD.saturating_add(8),
        LogicalValue::Decimal { .. } => VALUE_OVERHEAD.saturating_add(17),
        LogicalValue::Big(text) | LogicalValue::Str(text) => {
            VALUE_OVERHEAD.saturating_add(text.len())
        }
        LogicalValue::Bin(bytes) => VALUE_OVERHEAD.saturating_add(bytes.len()),
        LogicalValue::List(items) | LogicalValue::Set(items) => items.iter().fold(
            VALUE_OVERHEAD.saturating_add(std::mem::size_of::<usize>().saturating_mul(items.len())),
            |size, item| size.saturating_add(logical_value_bytes(item)),
        ),
        LogicalValue::Map(fields) => fields.iter().fold(
            VALUE_OVERHEAD.saturating_add(
                std::mem::size_of::<(String, LogicalValue)>().saturating_mul(fields.len()),
            ),
            |size, (key, value)| {
                size.saturating_add(key.len())
                    .saturating_add(logical_value_bytes(value))
            },
        ),
    }
}

#[cfg(test)]
pub(super) fn logical_value_bytes_for_test(value: &LogicalValue) -> usize {
    logical_value_bytes(value)
}

#[cfg(test)]
pub(super) fn record_item_bytes_for_test(item: &RecordItem) -> usize {
    record_item_bytes(item)
}

#[derive(Default)]
struct Totals {
    records: u64,
    interners: BTreeMap<String, InternerManager>,
    tx_commits: u64,
    peak_staged_bytes: u64,
}

impl Totals {
    fn merge(&mut self, load: RepoLoad) {
        self.records += load.records;
        self.interners.extend(load.interners);
        self.tx_commits += load.tx_commits;
        self.peak_staged_bytes = self.peak_staged_bytes.max(load.peak_staged_bytes);
    }
}

async fn loader_worker(
    mut rx: mpsc::Receiver<Chunk>,
    db: DbInstance,
    cap_bytes: u64,
    cancel: CancellationToken,
    fault: Option<String>,
    #[cfg(test)] worker_txs_peak: std::sync::Arc<AtomicU64>,
) -> Result<BTreeMap<String, RepoLoad>, LogicalImportError> {
    let mut caches = record::LoadCaches::default();
    let mut context = record::LoadContext::new(None, cap_bytes);
    let mut repos: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
    let mut open_repo: Option<String> = None;
    while let Some(chunk) = rx.recv().await {
        let before_records = context.stats.records;
        if open_repo
            .as_deref()
            .is_some_and(|repo| repo != chunk.repository)
        {
            let previous = open_repo.take().expect("open repository was present");
            let before_tx = context.stats.tx_commits;
            record::commit_remaining(&previous, &mut caches, &mut context, &cancel).await?;
            if let Some(owned) = repos.get_mut(&previous) {
                owned.1 += context.stats.tx_commits - before_tx;
            }
        }
        let before_tx = context.stats.tx_commits;
        for (position, item) in chunk.items {
            if cancel.is_cancelled() {
                return Err(LogicalImportError::Cancelled);
            }
            record::load_record(&db, item, &mut caches, &cancel, &mut context, position).await?;
        }
        #[cfg(test)]
        worker_txs_peak.fetch_max(caches.txs.len() as u64, Ordering::Relaxed);
        if open_repo.is_none() {
            open_repo = Some(chunk.repository.clone());
        }
        let owned = repos.entry(chunk.repository.clone()).or_default();
        owned.0 += context.stats.records - before_records;
        owned.1 += context.stats.tx_commits - before_tx;
        owned.2 = owned.2.max(context.stats.peak_staged_bytes);
        // The chunk (and with it the repository's run-ahead permit) is
        // dropped here, after the whole chunk is processed.
    }
    if cancel.is_cancelled() {
        return Err(LogicalImportError::Cancelled);
    }
    let mut loads = BTreeMap::new();
    for (repo, (records, tx_commits, peak_staged_bytes)) in repos {
        if fault.as_deref() == Some(repo.as_str()) {
            return Err(record::load(format!(
                "injected parallel chunk failure for repository '{repo}'"
            )));
        }
        let before_tx = context.stats.tx_commits;
        record::commit_remaining(&repo, &mut caches, &mut context, &cancel).await?;
        let tx_commits = tx_commits + (context.stats.tx_commits - before_tx);
        let interners = caches
            .interners
            .remove(&repo)
            .map(|interner| BTreeMap::from([(repo.clone(), interner)]))
            .unwrap_or_default();
        loads.insert(
            repo,
            RepoLoad {
                interners,
                records,
                tx_commits,
                peak_staged_bytes,
            },
        );
    }
    Ok(loads)
}
