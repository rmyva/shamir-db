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
//! of one repository are unchanged. Each repository may run ahead by at most
//! [`CHUNKS_IN_FLIGHT`] chunks of [`CHUNK_RECORDS`] records / [`CHUNK_BYTES`];
//! aggregate producer buffers are bounded by [`MAX_UNSENT_BYTES`]. Any worker
//! failure (or the injected test fault) stops the demultiplexer,
//! joins every worker and fails the whole import — nothing is published, the
//! driver discards the stage.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use shamir_db::engine::db_instance::db_instance::DbInstance;
use shamir_db::engine::table::InternerManager;
use shamir_db::ShamirDb;
use shamir_sync::backup::open_source_file;
use shamir_sync::replication_seed::{DumpReader, LogicalValue, PortableItem, RecordItem};
use tokio::sync::mpsc;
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

/// Channel chunks a repository may run ahead of its worker (bounded
/// run-ahead).
const CHUNKS_IN_FLIGHT: usize = 2;

/// Fixed upper bound on the number of live loader tasks. The previous design
/// spawned one long-lived Tokio worker per repository, so the task count —
/// and with it the worst-case concurrent engine write load — grew with the
/// artifact's repository count even though each channel was bounded. This
/// cap bounds the actual worker count; repositories are distributed over the
/// pool (a worker may own several repositories, but a repository is never
/// split across workers, which is what keeps its chunk order serial).
const MAX_LOADER_WORKERS: usize = 4;

/// Capacity of each worker's inbound chunk queue: enough slack that every
/// repository the worker owns can keep a full run-ahead in flight without
/// the demultiplexer starving the other workers.
const WORKER_QUEUE_CHUNKS: usize = MAX_LOADER_WORKERS * CHUNKS_IN_FLIGHT;

/// Aggregated counters of one parallel record-load attempt.
pub(super) struct ParallelLoad {
    pub(super) records: u64,
    pub(super) interners: BTreeMap<String, InternerManager>,
    pub(super) tx_commits: u64,
    pub(super) peak_staged_bytes: u64,
    pub(super) peak_unsent_bytes: u64,
}

/// One worker-bound chunk of a single repository's record stream.
struct Chunk {
    repository: String,
    items: Vec<RecordItem>,
}

/// Per-repository outbound chunk accumulator.
struct RepoChannel {
    /// Index into the fixed worker pool; fixed at first sight of the repo.
    worker: usize,
    pending: Vec<RecordItem>,
    pending_bytes: usize,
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
    let started = Instant::now();
    let result = run_inner(home, db_name, artifact, cancel, cap_bytes, fault).await;
    let outcome = match &result {
        Ok(_) => "ok",
        Err(LogicalImportError::Cancelled) => "cancelled",
        Err(_) => "error",
    };
    super::super::driver::phase(
        "record_load",
        started,
        &format!("outcome={outcome} mode=parallel"),
    );
    result
}

#[cfg(test)]
pub(super) async fn run_inner_for_test(
    home: &ShamirDb,
    db_name: &str,
    artifact: &Path,
    cancel: &CancellationToken,
    cap_bytes: u64,
    fault: Option<String>,
) -> Result<ParallelLoad, LogicalImportError> {
    run_inner(home, db_name, artifact, cancel, cap_bytes, fault).await
}

#[cfg(test)]
pub(super) const fn max_unsent_bytes_for_test() -> usize {
    MAX_UNSENT_BYTES
}

async fn run_inner(
    home: &ShamirDb,
    db_name: &str,
    artifact: &Path,
    cancel: &CancellationToken,
    cap_bytes: u64,
    fault: Option<String>,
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
        handles.push(tokio::spawn(loader_worker(
            rx,
            db.clone(),
            cap_bytes,
            cancel.clone(),
            fault.clone(),
        )));
    }
    let mut unsent_bytes = 0usize;
    // Repositories whose buffer went from empty to non-empty since the last
    // budget flush (may hold stale entries already emptied by a chunk send).
    let mut nonempty: Vec<String> = Vec::new();
    let mut peak_unsent_bytes = 0u64;
    let mut failure: Option<LogicalImportError> = None;
    let mut queue_closed: Option<String> = None;
    loop {
        let item = match reader
            .next_item()
            .map_err(|e| record::artifact_err(e, cancel))
        {
            Ok(item) => item,
            Err(error) => {
                failure.get_or_insert(error);
                break;
            }
        };
        let Some(item) = item else {
            break;
        };
        let PortableItem::Record(item) = item else {
            continue;
        };
        let repo = item.repository.clone();
        let worker = channels
            .get(&repo)
            .map_or(channels.len() % MAX_LOADER_WORKERS, |slot| slot.worker);
        let slot = channels.entry(repo.clone()).or_insert_with(|| RepoChannel {
            worker,
            pending: Vec::new(),
            pending_bytes: 0,
        });
        let item_bytes = record_item_bytes(&item);
        if slot.pending.is_empty() {
            nonempty.push(repo.clone());
        }
        slot.pending.push(item);
        slot.pending_bytes = slot.pending_bytes.saturating_add(item_bytes);
        unsent_bytes = unsent_bytes.saturating_add(item_bytes);
        peak_unsent_bytes = peak_unsent_bytes.max(u64::try_from(unsent_bytes).unwrap_or(u64::MAX));
        if slot.pending.len() >= CHUNK_RECORDS || slot.pending_bytes >= CHUNK_BYTES {
            if let Err(message) = send_pending(&repo, slot, &worker_txs, &mut unsent_bytes).await {
                queue_closed.get_or_insert(message);
            }
        }
        // Over the shared budget: flush every non-empty buffer once. Each
        // listed repository became non-empty by receiving a record, so the
        // flush work is amortized O(1) per record — never a rescan of all
        // repositories seen so far.
        if queue_closed.is_none() && unsent_bytes > MAX_UNSENT_BYTES {
            for target in std::mem::take(&mut nonempty) {
                let Some(slot) = channels.get_mut(&target) else {
                    continue;
                };
                if slot.pending.is_empty() {
                    continue;
                }
                if let Err(message) =
                    send_pending(&target, slot, &worker_txs, &mut unsent_bytes).await
                {
                    queue_closed.get_or_insert(message);
                    break;
                }
            }
        }
        if queue_closed.is_some() {
            break;
        }
    }
    // Flush every repository's final (sub-threshold) chunk, then close the
    // worker queues (the workers finish their tails) and join all of them so
    // no loader outlives the attempt even on the failure path.
    if failure.is_none() && queue_closed.is_none() {
        let pending_repositories: Vec<String> = channels
            .iter()
            .filter(|(_, slot)| !slot.pending.is_empty())
            .map(|(repo, _)| repo.clone())
            .collect();
        for repo in pending_repositories {
            let slot = channels
                .get_mut(&repo)
                .expect("pending repository remains present");
            if let Err(message) = send_pending(&repo, slot, &worker_txs, &mut unsent_bytes).await {
                queue_closed.get_or_insert(message);
                break;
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
    if failure.is_none() {
        failure = worker_failure.or_else(|| queue_closed.map(record::load));
    }
    if let Some(error) = failure {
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

async fn send_pending(
    repository: &str,
    slot: &mut RepoChannel,
    worker_txs: &[mpsc::Sender<Chunk>],
    unsent_bytes: &mut usize,
) -> Result<(), String> {
    let chunk_bytes = slot.pending_bytes;
    let chunk = std::mem::take(&mut slot.pending);
    slot.pending_bytes = 0;
    // A full worker queue only backpressures the demultiplexer — the worker
    // keeps draining its own queue, so this await cannot deadlock.
    worker_txs[slot.worker]
        .send(Chunk {
            repository: repository.to_owned(),
            items: chunk,
        })
        .await
        .map_err(|_| format!("record loader for '{repository}' stopped accepting chunks"))?;
    *unsent_bytes = unsent_bytes.saturating_sub(chunk_bytes);
    Ok(())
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
) -> Result<BTreeMap<String, RepoLoad>, LogicalImportError> {
    let mut caches = record::LoadCaches::default();
    let mut context = record::LoadContext::new(None, cap_bytes);
    let mut repos: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
    while let Some(chunk) = rx.recv().await {
        let before_records = context.stats.records;
        let before_tx = context.stats.tx_commits;
        let owned = repos.entry(chunk.repository.clone()).or_default();
        for item in chunk.items {
            if cancel.is_cancelled() {
                return Err(LogicalImportError::Cancelled);
            }
            record::load_record(&db, item, &mut caches, &cancel, &mut context).await?;
        }
        owned.0 += context.stats.records - before_records;
        owned.1 += context.stats.tx_commits - before_tx;
        owned.2 = owned.2.max(context.stats.peak_staged_bytes);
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
