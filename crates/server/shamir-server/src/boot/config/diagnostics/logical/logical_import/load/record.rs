//! The per-record load machinery shared by the serial and the parallel
//! record-load stage: admission arithmetic, the attempt-local commit
//! boundary, per-repo caches, record staging, and the tail commit. One
//! repository's stream is always processed serially and in dump order; the
//! parallel stage only ever runs these helpers on one worker per repository.

use std::cell::RefCell;
use std::collections::{btree_map::Entry, BTreeMap};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use shamir_db::access::Actor;
use shamir_db::codecs::interned::common::intern_string_key;
use shamir_db::codecs::interned::query_value_to_inner_with;
use shamir_db::engine::repo::RepoInstance;
use shamir_db::engine::table::{InternerManager, TableManager};
use shamir_types::types::record_id::RecordId;
use shamir_wal::{WalEntryV2, WalEventHeader, WalOpV2};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::super::error::LogicalImportError;

/// Records written between interner persist flushes. The artifact is
/// streamed one item at a time; never a whole table in memory.
pub(super) const RECORDS_PER_FLUSH: u32 = 500;

/// Records staged into one per-repo transaction before `commit_tx`; the
/// load is the sole writer, so Snapshot isolation cannot conflict.
pub(super) const RECORDS_PER_TX: u32 = 512;

/// Fixed production cap per import transaction. Admission counts complete
/// encoder-derived WAL entry bytes, including row ops, event header and delta.
pub(super) const RECORD_TX_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// Pending interner-delta bytes above which the repo interner is
/// persisted BEFORE any commit, so the delta resets and the names become
/// durable before any row that references them commits (the existing
/// CRIT-2 ordering: interner_manager.rs:447-461 flushes the chunk before
/// advancing the watermark).
pub(super) const DELTA_PERSIST_TRIGGER_BYTES: u64 = RECORD_TX_MAX_BYTES / 4;

/// One admission decision for the next record against the current batch.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(super) enum Admission {
    /// Stage the row into the open batch.
    Stage,
    /// Commit the open batch first, then re-run the admission.
    CommitFirst,
    /// Persist the repo interner first (delta resets), then re-run.
    PersistFirst,
    /// Refuse: even an empty batch cannot carry this row.
    Refuse,
}

pub(super) fn admission_for(
    pending: u32,
    batch_entry_len: u64,
    row_charge: u64,
    delta_len: u64,
    fixed_bytes: u64,
    cap_bytes: u64,
) -> (Admission, u64) {
    let next = fixed_bytes + batch_entry_len + delta_len + row_charge;
    if pending == 0 {
        if next <= cap_bytes {
            return (Admission::Stage, next);
        }
        if delta_len > 0 {
            return (Admission::PersistFirst, next);
        }
        return (Admission::Refuse, next);
    }
    if pending >= RECORDS_PER_TX || next > cap_bytes {
        (Admission::CommitFirst, next)
    } else {
        (Admission::Stage, next)
    }
}

/// Attempt-local commit boundary, cap override, and submission observer for tests.
#[doc(hidden)]
pub struct CommitBoundary {
    armed: bool,
    pub at_boundary: Arc<Notify>,
    pub resume: Arc<Notify>,
    pub submissions: Arc<AtomicU64>,
    pub submission_positions: Arc<std::sync::Mutex<Vec<u64>>>,
    cap_bytes: u64,
}

impl CommitBoundary {
    /// Narrow accessors for the stage dispatch: whether the deterministic
    /// serial path is requested, and the attempt's cap override.
    pub(super) fn is_armed(&self) -> bool {
        self.armed
    }

    pub(super) fn cap_bytes(&self) -> u64 {
        self.cap_bytes
    }

    pub fn armed() -> Self {
        Self {
            armed: true,
            at_boundary: Arc::new(Notify::new()),
            resume: Arc::new(Notify::new()),
            submissions: Arc::new(AtomicU64::new(0)),
            submission_positions: Arc::new(std::sync::Mutex::new(Vec::new())),
            cap_bytes: RECORD_TX_MAX_BYTES,
        }
    }

    pub fn armed_with_test_cap(cap_bytes: u64) -> Self {
        Self {
            armed: true,
            at_boundary: Arc::new(Notify::new()),
            resume: Arc::new(Notify::new()),
            submissions: Arc::new(AtomicU64::new(0)),
            submission_positions: Arc::new(std::sync::Mutex::new(Vec::new())),
            cap_bytes,
        }
    }

    pub fn disarmed() -> Self {
        Self {
            armed: false,
            at_boundary: Arc::new(Notify::new()),
            resume: Arc::new(Notify::new()),
            submissions: Arc::new(AtomicU64::new(0)),
            submission_positions: Arc::new(std::sync::Mutex::new(Vec::new())),
            cap_bytes: RECORD_TX_MAX_BYTES,
        }
    }
}

async fn commit_boundary_wait(
    boundary: Option<&CommitBoundary>,
    cancel: &CancellationToken,
    position: u64,
) -> Result<(), LogicalImportError> {
    if let Some(boundary) = boundary {
        if boundary.armed {
            boundary.at_boundary.notify_one();
            boundary.resume.notified().await;
        }
        if cancel.is_cancelled() {
            return Err(LogicalImportError::Cancelled);
        }
        if boundary.armed {
            boundary
                .submission_positions
                .lock()
                .expect("commit-boundary positions mutex poisoned")
                .push(position);
            boundary.submissions.fetch_add(1, Ordering::Relaxed);
        }
    } else if cancel.is_cancelled() {
        return Err(LogicalImportError::Cancelled);
    }
    Ok(())
}

/// Counters and peak staged bytes of one record-load attempt.
#[derive(Default)]
pub(super) struct LoadStats {
    pub(super) records: u64,
    pub(super) tx_commits: u64,
    pub(super) peak_staged_bytes: u64,
}

/// Sub-timer accumulators (unrounded `Duration`) of one record-load
/// attempt: `read_ms` is the artifact-frame await, `handle_ms` the
/// repo/interner/table handle acquisition, `decode_ms` the value
/// conversion + interning + `to_bytes` encoding.
#[derive(Default)]
pub(super) struct LoadTimings {
    pub(super) read_ms: Duration,
    pub(super) handle_ms: Duration,
    pub(super) decode_ms: Duration,
    pub(super) stage_ms: Duration,
    pub(super) commit_ms: Duration,
    pub(super) interner_flush_ms: Duration,
}

/// Attempt-local state shared by the streaming record-load helpers. In the
/// parallel stage each repository worker owns its own context; the serial
/// stage shares one context across all repositories.
pub(super) struct LoadContext<'a> {
    pub(super) boundary: Option<&'a CommitBoundary>,
    pub(super) cap_bytes: u64,
    pub(super) timings: LoadTimings,
    pub(super) stats: LoadStats,
}

impl<'a> LoadContext<'a> {
    pub(super) fn new(boundary: Option<&'a CommitBoundary>, cap_bytes: u64) -> Self {
        Self {
            boundary,
            cap_bytes,
            timings: LoadTimings::default(),
            stats: LoadStats::default(),
        }
    }
}

/// Per-repo caches and open transactions of one record-load attempt.
#[derive(Default)]
pub(super) struct LoadCaches {
    pub(super) tables: BTreeMap<String, TableManager>,
    pub(super) interners: BTreeMap<String, InternerManager>,
    pub(super) pending: BTreeMap<String, u32>,
    pub(super) repos: BTreeMap<String, RepoInstance>,
    pub(super) txs: BTreeMap<
        String,
        (
            shamir_tx::TxContext,
            shamir_tx::SnapshotGuard,
            u32,
            u64,
            u64,
            u64,
        ),
    >,
    /// Per-repo new interned ids (id → original name), deduplicated by id.
    pub(super) delta_new: BTreeMap<String, BTreeMap<u64, String>>,
    /// Exact WAL skeleton bytes for the current batch's touched tables.
    pub(super) fixed_bytes: BTreeMap<String, u64>,
    /// Touched table token → exported table name for the real event header.
    pub(super) touched_tables: BTreeMap<String, BTreeMap<u64, String>>,
    /// Highest raw key already staged per `repo/table` in dump order: the
    /// load-phase twin of the preflight order/duplicate refusal, so a chunk
    /// split can never hide a duplicate that straddles chunk boundaries.
    pub(super) order: BTreeMap<String, Vec<u8>>,
}

pub(super) fn fixed_entry_bytes(
    repo: &str,
    tables: &BTreeMap<u64, String>,
) -> Result<u64, LogicalImportError> {
    let entry = WalEntryV2 {
        txn_id: 0,
        repo_id_interned: 0,
        started_at_ns: 0,
        commit_version: 0,
        ops: vec![],
        interner_delta: vec![],
        event: Some(WalEventHeader {
            repo: repo.to_string(),
            actor: Actor::System,
            tx_id: 0,
            timestamp_ns: 0,
            table_names: tables
                .iter()
                .map(|(token, name)| (*token, name.clone()))
                .collect(),
            extra_changes: vec![],
        }),
    };
    entry
        .encoded_len()
        .map(|length| {
            length as u64
                + tables
                    .keys()
                    .map(|token| {
                        // The two per-table ops the commit adds to the rows.
                        let counter = WalOpV2::CounterDelta {
                            table_id_interned: *token,
                            delta: 0,
                        };
                        let incarnation = WalOpV2::TableIncarnation {
                            table_id_interned: *token,
                            incarnation: RecordId([0; 16]),
                        };
                        (counter.encoded_len() + incarnation.encoded_len()) as u64
                    })
                    .sum::<u64>()
        })
        .map_err(|e| load(format!("cannot size import entry skeleton: {e}")))
}

pub(super) fn delta_encoded_len(
    repo: &str,
    tables: &BTreeMap<u64, String>,
    delta: Option<&BTreeMap<u64, String>>,
) -> Result<usize, LogicalImportError> {
    let entries = delta
        .into_iter()
        .flat_map(|values| values.iter())
        .map(|(id, name)| (0, name.clone(), *id))
        .collect();
    let entry = WalEntryV2 {
        txn_id: 0,
        repo_id_interned: 0,
        started_at_ns: 0,
        commit_version: 0,
        ops: vec![],
        interner_delta: entries,
        event: Some(WalEventHeader {
            repo: repo.to_string(),
            actor: Actor::System,
            tx_id: 0,
            timestamp_ns: 0,
            table_names: tables
                .iter()
                .map(|(token, name)| (*token, name.clone()))
                .collect(),
            extra_changes: vec![],
        }),
    };
    let mut empty = entry.clone();
    empty.interner_delta.clear();
    Ok(entry
        .encoded_len()
        .map_err(|e| load(format!("cannot size import delta: {e}")))?
        - empty
            .encoded_len()
            .map_err(|e| load(format!("cannot size import delta skeleton: {e}")))?)
}

/// Refuse a record whose raw key is not strictly greater than the highest
/// key already staged for the same table. The dump is verified to carry
/// per-table keys strictly ascending, so this can only fire on a corrupted
/// or adversarial artifact whose chunk boundaries would otherwise hide the
/// duplicate/out-of-order pair from a per-chunk check.
pub(super) fn check_record_order(
    seen: &mut BTreeMap<String, Vec<u8>>,
    repo: &str,
    table: &str,
    key: &[u8],
) -> Result<(), LogicalImportError> {
    let name = format!("{repo}/{table}");
    match seen.entry(name) {
        Entry::Vacant(slot) => {
            slot.insert(key.to_vec());
            Ok(())
        }
        Entry::Occupied(mut slot) => {
            let previous = slot.get().clone();
            if key == previous.as_slice() {
                Err(LogicalImportError::DuplicateRecordKey {
                    repository: repo.to_string(),
                    table: table.to_string(),
                    key_preview: key_preview(key),
                    raw_key_len: key.len(),
                })
            } else if key < previous.as_slice() {
                Err(LogicalImportError::OutOfOrderRecordKey {
                    repository: repo.to_string(),
                    table: table.to_string(),
                    key_preview: key_preview(key),
                    raw_key_len: key.len(),
                })
            } else {
                slot.insert(key.to_vec());
                Ok(())
            }
        }
    }
}

fn key_preview(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut preview, byte| {
        let _ = write!(preview, "\\x{byte:02x}");
        preview
    })
}

pub(super) fn load(message: String) -> LogicalImportError {
    LogicalImportError::Load(message)
}

pub(super) fn artifact_err(
    e: shamir_sync::replication_seed::SeedError,
    cancel: &CancellationToken,
) -> LogicalImportError {
    if cancel.is_cancelled() {
        LogicalImportError::Cancelled
    } else {
        LogicalImportError::Artifact(e)
    }
}

pub(super) async fn load_record(
    db: &shamir_db::engine::db_instance::db_instance::DbInstance,
    record: shamir_sync::replication_seed::RecordItem,
    caches: &mut LoadCaches,
    cancel: &CancellationToken,
    context: &mut LoadContext<'_>,
    // 1-based position of the record over the WHOLE artifact's record
    // stream, so typed refusals and stored commit positions are global even
    // when several workers split the stream (the serial path passes
    // `context.stats.records + 1`, which is the same ordinal).
    position: u64,
) -> Result<(), LogicalImportError> {
    let key: [u8; 16] = record
        .raw_key
        .as_slice()
        .try_into()
        .map_err(|_| load("record key is not 16 bytes".into()))?;
    check_record_order(
        &mut caches.order,
        &record.repository,
        &record.table,
        &record.raw_key,
    )?;
    let handles = Instant::now();
    let repo = match caches.repos.get(&record.repository) {
        Some(repo) => repo.clone(),
        None => match db.get_repo(&record.repository) {
            Some(repo) => {
                caches.repos.insert(record.repository.clone(), repo.clone());
                repo
            }
            None => {
                context.timings.handle_ms += handles.elapsed();
                return Err(load("repository disappeared".into()));
            }
        },
    };
    let manager = match caches.interners.get(&record.repository) {
        Some(manager) => manager.clone(),
        None => {
            let result = repo.repo_interner().await;
            let manager = match result {
                Ok(manager) => manager,
                Err(error) => {
                    context.timings.handle_ms += handles.elapsed();
                    return Err(load(error.to_string()));
                }
            };
            caches
                .interners
                .insert(record.repository.clone(), manager.clone());
            manager
        }
    };
    let table_key = format!("{}/{}", record.repository, record.table);
    let table = match caches.tables.get(&table_key) {
        Some(table) => table.clone(),
        None => {
            let result = db.get_table(&record.repository, &record.table).await;
            let table = match result {
                Ok(table) => table,
                Err(error) => {
                    context.timings.handle_ms += handles.elapsed();
                    return Err(load(error.to_string()));
                }
            };
            caches.tables.insert(table_key, table.clone());
            table
        }
    };
    let interner_result = manager.get().await;
    context.timings.handle_ms += handles.elapsed();
    let interner = interner_result.map_err(|error| load(error.to_string()))?;
    let decode = Instant::now();
    let mut row_names = BTreeMap::<u64, String>::new();
    let decoded = shamir_sync::replication_seed::into_query_value(record.value)
        .map_err(|e| e.to_string())
        .and_then(|value| {
            let inner = {
                let names = RefCell::new(&mut row_names);
                query_value_to_inner_with(&value, &|name| {
                    let id = intern_string_key(interner, name)?;
                    if id.id() as usize > manager.persisted_high_water() {
                        names
                            .borrow_mut()
                            .entry(id.id())
                            .or_insert_with(|| name.to_string());
                    }
                    Ok(id)
                })
                .map_err(|e| e.to_string())?
            };
            let bytes = inner.to_bytes().map_err(|e| e.to_string())?;
            Ok::<_, String>((inner, bytes))
        });
    context.timings.decode_ms += decode.elapsed();
    let (inner, bytes) = decoded.map_err(load)?;
    let body_len = bytes.len() as u64;
    let table_token = table.table_token();
    let mut row_tables = caches
        .touched_tables
        .get(&record.repository)
        .cloned()
        .unwrap_or_default();
    row_tables.insert(table_token, record.table.clone());
    let (mut tx, mut guard, mut pending, mut ops_len, mut staged, _) =
        match caches.txs.remove(&record.repository) {
            Some(v) => v,
            None => {
                let (tx, guard) = pending_tx(&repo).await?;
                (tx, guard, 0, 0, 0, 0)
            }
        };

    // Trigger check follows this row's interning and precedes its admission.
    // Persisting the trigger-crossing row means it contributes no subsequent
    // delta tuple, even when admission first commits the prior batch.
    let mut delta_before_row = caches
        .delta_new
        .get(&record.repository)
        .cloned()
        .unwrap_or_default();
    for (id, name) in &row_names {
        if *id as usize > manager.persisted_high_water() {
            delta_before_row.entry(*id).or_insert_with(|| name.clone());
        }
    }
    let trigger_delta_len =
        delta_encoded_len(&record.repository, &row_tables, Some(&delta_before_row))? as u64;
    let trigger_persisted_row_names = if trigger_delta_len > DELTA_PERSIST_TRIGGER_BYTES {
        let started = Instant::now();
        let result = manager.persist().await;
        context.timings.interner_flush_ms += started.elapsed();
        result.map_err(|e| load(e.to_string()))?;
        caches
            .delta_new
            .insert(record.repository.clone(), BTreeMap::new());
        true
    } else {
        false
    };

    // The encoded body moves into the WAL op by handle (`bytes::Bytes`), so
    // this is a cheap ownership transfer, not a payload copy.
    let put = WalOpV2::Put {
        table_id_interned: table_token,
        rid: RecordId(key),
        body: bytes,
    };
    let row_charge = put.encoded_len() as u64;
    let mut retry = 0;
    loop {
        let mut candidate_delta = caches
            .delta_new
            .get(&record.repository)
            .cloned()
            .unwrap_or_default();
        for (id, name) in &row_names {
            if !trigger_persisted_row_names && *id as usize > manager.persisted_high_water() {
                candidate_delta.entry(*id).or_insert_with(|| name.clone());
            }
        }
        let mut candidate_tables = row_tables.clone();
        candidate_tables.insert(table_token, record.table.clone());
        let fixed = fixed_entry_bytes(&record.repository, &candidate_tables)?;
        let candidate_delta_len = delta_encoded_len(
            &record.repository,
            &candidate_tables,
            Some(&candidate_delta),
        )? as u64;
        let (decision, next) = admission_for(
            pending,
            ops_len,
            row_charge,
            candidate_delta_len,
            fixed,
            context.cap_bytes,
        );
        match decision {
            Admission::Stage => {
                caches
                    .delta_new
                    .insert(record.repository.clone(), candidate_delta);
                caches
                    .touched_tables
                    .insert(record.repository.clone(), candidate_tables.clone());
                caches.fixed_bytes.insert(record.repository.clone(), fixed);
                break;
            }
            Admission::CommitFirst => {
                commit_boundary_wait(context.boundary, cancel, position).await?;
                let started = Instant::now();
                let result = repo.commit_tx(tx).await;
                context.timings.commit_ms += started.elapsed();
                result.map_err(|e| load(format!("cannot commit import batch: {e}")))?;
                context.stats.tx_commits += 1;
                drop(guard);
                let (new_tx, new_guard) = pending_tx(&repo).await?;
                tx = new_tx;
                guard = new_guard;
                pending = 0;
                ops_len = 0;
                staged = 0;
                // The just-committed transaction's delta is gone. Re-admit
                // only this incoming row's unpersisted names on the retry.
                caches.delta_new.insert(
                    record.repository.clone(),
                    if trigger_persisted_row_names {
                        BTreeMap::new()
                    } else {
                        row_names
                            .iter()
                            .filter(|(id, _)| **id as usize > manager.persisted_high_water())
                            .map(|(id, name)| (*id, name.clone()))
                            .collect()
                    },
                );
                row_tables.clear();
                row_tables.insert(table_token, record.table.clone());
                caches
                    .touched_tables
                    .insert(record.repository.clone(), row_tables.clone());
                caches.fixed_bytes.insert(
                    record.repository.clone(),
                    fixed_entry_bytes(&record.repository, &row_tables)?,
                );
                retry += 1;
                if retry > 3 {
                    return Err(LogicalImportError::RecordTooLarge {
                        position,
                        bound_bytes: next,
                        cap_bytes: context.cap_bytes,
                    });
                }
            }
            Admission::PersistFirst => {
                let started = Instant::now();
                let result = manager.persist().await;
                context.timings.interner_flush_ms += started.elapsed();
                result.map_err(|e| load(e.to_string()))?;
                caches
                    .delta_new
                    .insert(record.repository.clone(), BTreeMap::new());
                retry += 1;
                if retry > 3 {
                    return Err(LogicalImportError::RecordTooLarge {
                        position,
                        bound_bytes: next,
                        cap_bytes: context.cap_bytes,
                    });
                }
            }
            Admission::Refuse => {
                return Err(LogicalImportError::RecordTooLarge {
                    position,
                    bound_bytes: next,
                    cap_bytes: context.cap_bytes,
                })
            }
        }
    }
    let started = Instant::now();
    let result = table.set_tx(RecordId(key), &inner, Some(&mut tx)).await;
    context.timings.stage_ms += started.elapsed();
    result.map_err(|e| load(e.to_string()))?;
    ops_len += row_charge;
    staged += body_len + 16;
    pending += 1;
    context.stats.peak_staged_bytes = context.stats.peak_staged_bytes.max(staged);
    caches.txs.insert(
        record.repository.clone(),
        (tx, guard, pending, ops_len, staged, position),
    );
    let count = caches.pending.entry(record.repository.clone()).or_insert(0);
    *count += 1;
    if *count >= RECORDS_PER_FLUSH {
        let started = Instant::now();
        let result = manager.persist().await;
        context.timings.interner_flush_ms += started.elapsed();
        result.map_err(|e| load(e.to_string()))?;
        caches
            .delta_new
            .insert(record.repository.clone(), BTreeMap::new());
        *count = 0;
    }
    context.stats.records += 1;
    Ok(())
}

/// Fresh transaction for a repository: the import is the sole writer, so
/// Snapshot isolation is safe.
pub(super) async fn pending_tx(
    repo: &RepoInstance,
) -> Result<(shamir_tx::TxContext, shamir_tx::SnapshotGuard), LogicalImportError> {
    repo.begin_tx(shamir_tx::IsolationLevel::Snapshot)
        .await
        .map_err(|e| load(format!("cannot begin import transaction: {e}")))
}

/// Commit the still-open per-repo transaction of a finished stream: the
/// interner trigger check, the byte bound and the (optional) test boundary
/// all behave exactly like a mid-stream [`RECORDS_PER_TX`] commit.
pub(super) async fn commit_remaining(
    name: &str,
    caches: &mut LoadCaches,
    context: &mut LoadContext<'_>,
    cancel: &CancellationToken,
) -> Result<(), LogicalImportError> {
    let Some((tx, guard, pending, ops_len, _staged, last_position)) = caches.txs.remove(name)
    else {
        return Ok(());
    };
    if pending == 0 {
        return Ok(());
    }
    let tables = caches
        .touched_tables
        .get(name)
        .ok_or_else(|| load("touched tables missing".into()))?;
    let mut delta_len = delta_encoded_len(name, tables, caches.delta_new.get(name))? as u64;
    if delta_len > DELTA_PERSIST_TRIGGER_BYTES {
        let interner = caches
            .interners
            .get(name)
            .ok_or_else(|| load(format!("interner '{name}' disappeared")))?;
        let started = Instant::now();
        let result = interner.persist().await;
        context.timings.interner_flush_ms += started.elapsed();
        result.map_err(|e| load(format!("cannot persist interner: {e}")))?;
        caches.delta_new.insert(name.to_string(), BTreeMap::new());
        delta_len = 0;
    }
    let fixed = caches.fixed_bytes.get(name).copied().unwrap_or(0);
    let bound = fixed + ops_len + delta_len;
    if bound > context.cap_bytes {
        return Err(LogicalImportError::RecordTooLarge {
            position: last_position,
            bound_bytes: bound,
            cap_bytes: context.cap_bytes,
        });
    }
    let repo = caches
        .repos
        .get(name)
        .ok_or_else(|| load(format!("repository '{name}' disappeared")))?;
    commit_boundary_wait(context.boundary, cancel, last_position).await?;
    let started = Instant::now();
    let result = repo.commit_tx(tx).await;
    context.timings.commit_ms += started.elapsed();
    result.map_err(|e| load(format!("cannot commit import batch: {e}")))?;
    context.stats.tx_commits += 1;
    drop(guard);
    Ok(())
}
