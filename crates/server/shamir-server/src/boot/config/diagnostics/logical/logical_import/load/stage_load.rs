//! Definitions before records: format-stamp the stage like a fresh boot,
//! open the engine inside the stage, mint disabled identities, create the
//! database/repositories/tables with their exported settings, then stream
//! the records with their exact 16-byte keys in bounded batches.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use shamir_db::access::{principal64, Actor};
use shamir_db::codecs::interned::common::intern_string_key;
use shamir_db::codecs::interned::query_value_to_inner_with;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig, RepoInstance};
use shamir_db::engine::table::{InternerManager, TableManager};
use shamir_db::storage::storage_membuffer::MemBufferConfig;
use shamir_db::{ShamirDb, SystemStoreConfig};
use shamir_server_security::user_directory::FjallUserDirectory;
use shamir_sync::format_stamp::{check_data_dir, EpochPolicy, IgnoreSet, StampMode};
use shamir_sync::replication_seed::{
    into_query_value, verify_dump_file, DumpReader, PortableItem, RecordItem, RepositoryEngine,
    RepositoryItem, TableItem,
};
use shamir_tx::{IsolationLevel, SnapshotGuard, TxContext};
use shamir_types::types::record_id::RecordId;
use shamir_wal::{WalEntryV2, WalEventHeader, WalOpV2};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::super::driver::phase;
use super::super::error::LogicalImportError;
use super::super::reader::CancelledRead;
use super::super::LogicalImportArgs;
use super::preflight::Preflight;

/// Records written between interner persist flushes. The artifact is
/// streamed one item at a time; never a whole table in memory.
const RECORDS_PER_FLUSH: u32 = 500;

/// Records staged into one per-repo transaction before `commit_tx`; the
/// load is the sole writer, so Snapshot isolation cannot conflict.
const RECORDS_PER_TX: u32 = 512;

/// Fixed production cap per import transaction. Admission counts complete
/// encoder-derived WAL entry bytes, including row ops, event header and delta.
const RECORD_TX_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// Pending interner-delta bytes above which the repo interner is
/// persisted BEFORE any commit, so the delta resets and the names become
/// durable before any row that references them commits (the existing
/// CRIT-2 ordering: interner_manager.rs:447-461 flushes the chunk before
/// advancing the watermark).
const DELTA_PERSIST_TRIGGER_BYTES: u64 = RECORD_TX_MAX_BYTES / 4;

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
struct LoadStats {
    records: u64,
    tx_commits: u64,
    peak_staged_bytes: u64,
}

/// Sub-timer accumulators (unrounded `Duration`) of one record-load
/// attempt: `read_ms` is the artifact-frame await, `handle_ms` the
/// repo/interner/table handle acquisition, `decode_ms` the value
/// conversion + interning + `to_bytes` encoding.
#[derive(Default)]
struct LoadTimings {
    read_ms: Duration,
    handle_ms: Duration,
    decode_ms: Duration,
    stage_ms: Duration,
    commit_ms: Duration,
    interner_flush_ms: Duration,
}

/// Attempt-local state shared by the streaming record-load helpers.
struct LoadContext<'a> {
    boundary: Option<&'a CommitBoundary>,
    cap_bytes: u64,
    timings: LoadTimings,
    stats: LoadStats,
}

pub(crate) struct Loaded {
    pub(crate) home: ShamirDb,
    pub(crate) db_name: String,
    /// Minted identity name → principal64 catalogue owner id.
    pub(crate) owner_ids: BTreeMap<String, u64>,
    /// Records written during the streaming record-load phase.
    pub(crate) records: u64,
    /// `commit_tx` batch commits issued by the record-load stage.
    pub(crate) tx_commits: u64,
    /// Highest staged bytes observed at any flush decision point.
    pub(crate) peak_staged_bytes: u64,
}

/// The staged directory must look like a fresh server data dir: the same
/// `check_data_dir` Writer gate a fresh boot runs (it writes the format
/// stamp as the first file of the empty stage), then `ShamirDb::init` with
/// the same `shamir_db_meta.redb` layout the launcher uses.
pub(crate) async fn run(
    stage: &Path,
    artifact: &Path,
    pf: &Preflight,
    args: &LogicalImportArgs,
    cancel: &CancellationToken,
    boundary: Option<CommitBoundary>,
) -> Result<Loaded, LogicalImportError> {
    if cancel.is_cancelled() {
        return Err(LogicalImportError::Cancelled);
    }
    let init_started = Instant::now();
    check_data_dir(
        stage,
        StampMode::Writer,
        &IgnoreSet::none(),
        &EpochPolicy::compiled(),
    )
    .map_err(|e| load(format!("format stamp gate refused the stage: {e}")))?;
    let home = ShamirDb::init(SystemStoreConfig::Fjall(stage.join("shamir_db_meta.redb")))
        .await
        .map_err(|e| load(format!("cannot open the staged engine: {e}")))?;
    let user_dir = FjallUserDirectory::open(stage.join("users"))
        .map_err(|e| load(format!("cannot open the staged user directory: {e}")))?;
    phase(
        "init",
        init_started,
        &format!("identities={}", pf.identities.len()),
    );

    let definitions_started = Instant::now();
    let mut owner_ids = BTreeMap::new();
    let mut user_ids = BTreeMap::new();
    for name in pf.identities.keys() {
        let user_id = user_dir
            .insert_disabled_import(name.clone(), args.as_db.clone())
            .map_err(|e| load(format!("cannot mint disabled identity '{name}': {e}")))?;
        user_ids.insert(name.clone(), user_id);
        owner_ids.insert(name.clone(), principal64(user_id));
    }

    let db_name = args
        .as_db
        .clone()
        .unwrap_or_else(|| pf.database.name.clone());
    let db_owner = actor_for(pf.database.owner.as_deref(), &user_ids)?;
    home.create_db_as(&db_name, db_owner)
        .await
        .map_err(|e| load(format!("cannot create database '{db_name}': {e}")))?;

    for item in pf.repos.values() {
        let owner = actor_for(item.owner.as_deref(), &user_ids)?;
        create_repo(&home, stage, &db_name, item, owner).await?;
    }
    for item in pf.tables.values() {
        let owner = actor_for(item.owner.as_deref(), &user_ids)?;
        create_table(&home, &db_name, item, owner).await?;
    }
    phase(
        "definitions",
        definitions_started,
        &format!("repositories={} tables={}", pf.repos.len(), pf.tables.len()),
    );
    let cap_bytes = boundary
        .as_ref()
        .filter(|boundary| boundary.armed)
        .map_or(RECORD_TX_MAX_BYTES, |boundary| boundary.cap_bytes);
    let (records, interners, tx_commits, peak_staged_bytes) = load_records(
        &home,
        &db_name,
        artifact,
        cancel,
        boundary.as_ref(),
        cap_bytes,
    )
    .await?;

    let persist_started = Instant::now();
    for (repo, interner) in &interners {
        interner
            .persist()
            .await
            .map_err(|e| load(format!("cannot persist interner for '{repo}': {e}")))?;
    }
    phase(
        "interner_persist",
        persist_started,
        &format!("repos={}", interners.len()),
    );

    let reverify_started = Instant::now();
    verify_input_unchanged(artifact, pf).await?;
    phase("input_reverify", reverify_started, "");

    Ok(Loaded {
        home,
        db_name,
        owner_ids,
        records,
        tx_commits,
        peak_staged_bytes,
    })
}

/// Owner names resolve ONLY through identities minted from the artifact;
/// an unresolved owner is a typed refusal, never a silent System grant.
fn actor_for(
    owner: Option<&str>,
    user_ids: &BTreeMap<String, [u8; 16]>,
) -> Result<Actor, LogicalImportError> {
    match owner {
        None => Ok(Actor::System),
        Some(name) => {
            let user_id = user_ids
                .get(name)
                .ok_or_else(|| load(format!("owner '{name}' is not an exported identity")))?;
            Ok(Actor::User(principal64(*user_id)))
        }
    }
}

async fn create_repo(
    home: &ShamirDb,
    stage: &Path,
    db_name: &str,
    item: &RepositoryItem,
    owner: Actor,
) -> Result<(), LogicalImportError> {
    if item.engine != RepositoryEngine::Fjall {
        return Err(load(format!(
            "repository '{}' has unsupported engine kind (only persisted Fjall is importable)",
            item.name
        )));
    }
    if item.durability != shamir_sync::replication_seed::Durability::Default {
        return Err(load(format!(
            "repository '{}' has a durability override that the exporter refuses to emit",
            item.name
        )));
    }
    // Mirror the launcher's default-repository path convention: one
    // `<data-dir>/shamir_db_<db>_<repo>.redb` store per repository.
    let path = stage.join(format!("shamir_db_{db_name}_{}.redb", item.name));
    let config = RepoConfig::new(item.name.clone(), BoxRepoFactory::fjall(path));
    home.add_repo_as_with_durability(db_name, config, owner, None)
        .await
        .map_err(|e| load(format!("cannot create repository '{}': {e}", item.name)))
}

async fn create_table(
    home: &ShamirDb,
    db_name: &str,
    item: &TableItem,
    owner: Actor,
) -> Result<(), LogicalImportError> {
    home.add_table_as(
        db_name,
        &item.repository,
        &item.name,
        item.enable_indexes,
        owner,
    )
    .await
    .map_err(|e| {
        load(format!(
            "cannot create table '{}/{}': {e}",
            item.repository, item.name
        ))
    })?;
    // The validate stage re-reads the staged content through the engine
    // read facade, which refuses unopened tables (a booted server opens
    // every catalogue table); open each created table regardless of TTL.
    let db = home
        .get_db(db_name)
        .ok_or_else(|| load("database disappeared during load".to_string()))?;
    let table = db
        .get_table(&item.repository, &item.name)
        .await
        .map_err(|e| {
            load(format!(
                "cannot open table '{}/{}': {e}",
                item.repository, item.name
            ))
        })?;
    let Some(ttl) = item.buffer_ttl_ms else {
        return Ok(());
    };
    table
        .set_buffer_config(&MemBufferConfig {
            ttl_ms: Some(ttl),
            ..MemBufferConfig::default()
        })
        .await
        .map_err(|e| {
            load(format!(
                "cannot set buffer TTL for '{}/{}': {e}",
                item.repository, item.name
            ))
        })
}

/// Per-repo caches and open transactions of one record-load attempt.
#[derive(Default)]
struct LoadCaches {
    tables: BTreeMap<String, TableManager>,
    interners: BTreeMap<String, InternerManager>,
    pending: BTreeMap<String, u32>,
    repos: BTreeMap<String, RepoInstance>,
    txs: BTreeMap<String, (TxContext, SnapshotGuard, u32, u64, u64, u64)>,
    /// Per-repo new interned ids (id → original name), deduplicated by id.
    delta_new: BTreeMap<String, BTreeMap<u64, String>>,
    /// Exact WAL skeleton bytes for the current batch's touched tables.
    fixed_bytes: BTreeMap<String, u64>,
    /// Touched table token → exported table name for the real event header.
    touched_tables: BTreeMap<String, BTreeMap<u64, String>>,
}

fn fixed_entry_bytes(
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
                        WalOpV2::CounterDelta {
                            table_id_interned: *token,
                            delta: 0,
                        }
                        .encoded_len() as u64
                    })
                    .sum::<u64>()
        })
        .map_err(|e| load(format!("cannot size import entry skeleton: {e}")))
}

fn delta_encoded_len(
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

/// Stream the Records section through `TableManager::set_tx` inside one
/// per-repo transaction per [`RECORDS_PER_TX`] records or
/// [`RECORD_TX_MAX_BYTES`] staged bytes, carrying the exact exported 16-byte
/// raw key and the converted value. Returns the record count, the per-repo
/// interners (their final persist runs in `run`) and the attempt's commit/
/// peak counters. Prints the `record_load` phase line on BOTH success and
/// failure/cancel exit paths (timings accumulated up to the failure point).
async fn load_records(
    home: &ShamirDb,
    db_name: &str,
    artifact: &Path,
    cancel: &CancellationToken,
    boundary: Option<&CommitBoundary>,
    cap_bytes: u64,
) -> Result<(u64, BTreeMap<String, InternerManager>, u64, u64), LogicalImportError> {
    let started = Instant::now();
    let mut context = LoadContext {
        boundary,
        cap_bytes,
        timings: LoadTimings::default(),
        stats: LoadStats::default(),
    };
    let result = load_records_inner(home, db_name, artifact, cancel, &mut context).await;
    let outcome = match &result {
        Ok(_) => "ok",
        Err(LogicalImportError::Cancelled) => "cancelled",
        Err(_) => "error",
    };
    phase(
        "record_load",
        started,
        &format!(
            "records={} commits={} peak_bytes={} outcome={} read_ms={} handle_ms={} \
             decode_ms={} stage_ms={} commit_ms={} interner_flush_ms={}",
            context.stats.records,
            context.stats.tx_commits,
            context.stats.peak_staged_bytes,
            outcome,
            context.timings.read_ms.as_millis(),
            context.timings.handle_ms.as_millis(),
            context.timings.decode_ms.as_millis(),
            context.timings.stage_ms.as_millis(),
            context.timings.commit_ms.as_millis(),
            context.timings.interner_flush_ms.as_millis()
        ),
    );
    result.map(|(records, interners)| {
        (
            records,
            interners,
            context.stats.tx_commits,
            context.stats.peak_staged_bytes,
        )
    })
}

async fn load_records_inner(
    home: &ShamirDb,
    db_name: &str,
    artifact: &Path,
    cancel: &CancellationToken,
    context: &mut LoadContext<'_>,
) -> Result<(u64, BTreeMap<String, InternerManager>), LogicalImportError> {
    let db = home
        .get_db(db_name)
        .ok_or_else(|| load("database disappeared during load".to_string()))?;
    let file = std::fs::File::open(artifact)?;
    let mut reader = DumpReader::new(CancelledRead::new(file, cancel.clone()))
        .map_err(|e| artifact_err(e, cancel))?;
    let mut caches = LoadCaches::default();
    loop {
        let started = Instant::now();
        let result = reader.next_item();
        context.timings.read_ms += started.elapsed();
        match result.map_err(|e| artifact_err(e, cancel))? {
            Some(PortableItem::Record(record)) => {
                load_record(&db, record, &mut caches, cancel, context).await?;
                context.stats.records += 1;
            }
            Some(_) => continue,
            None => break,
        }
    }
    for (name, (tx, guard, pending, ops_len, _staged, last_position)) in caches.txs {
        if pending == 0 {
            continue;
        }
        let tables = caches
            .touched_tables
            .get(&name)
            .ok_or_else(|| load("touched tables missing".into()))?;
        let mut delta_len = delta_encoded_len(&name, tables, caches.delta_new.get(&name))? as u64;
        if delta_len > DELTA_PERSIST_TRIGGER_BYTES {
            let interner = caches
                .interners
                .get(&name)
                .ok_or_else(|| load(format!("interner '{name}' disappeared")))?;
            let started = Instant::now();
            let result = interner.persist().await;
            context.timings.interner_flush_ms += started.elapsed();
            result.map_err(|e| load(format!("cannot persist interner: {e}")))?;
            caches.delta_new.insert(name.clone(), BTreeMap::new());
            delta_len = 0;
        }
        let fixed = caches.fixed_bytes.get(&name).copied().unwrap_or(0);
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
            .get(&name)
            .ok_or_else(|| load(format!("repository '{name}' disappeared")))?;
        commit_boundary_wait(context.boundary, cancel, last_position).await?;
        let started = Instant::now();
        let result = repo.commit_tx(tx).await;
        context.timings.commit_ms += started.elapsed();
        result.map_err(|e| load(format!("cannot commit import batch: {e}")))?;
        context.stats.tx_commits += 1;
        drop(guard);
    }
    Ok((context.stats.records, caches.interners))
}

async fn load_record(
    db: &shamir_db::engine::db_instance::db_instance::DbInstance,
    record: RecordItem,
    caches: &mut LoadCaches,
    cancel: &CancellationToken,
    context: &mut LoadContext<'_>,
) -> Result<(), LogicalImportError> {
    let key: [u8; 16] = record
        .raw_key
        .try_into()
        .map_err(|_| load("record key is not 16 bytes".into()))?;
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
    let decoded = into_query_value(record.value)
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
    let position = context.stats.records + 1;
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

    let put = WalOpV2::Put {
        table_id_interned: table_token,
        rid: RecordId(key),
        body: bytes.clone(),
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
                result.map_err(|e| load(e.to_string()))?;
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
    Ok(())
}

/// Fresh transaction for a repository: the import is the sole writer, so
/// Snapshot isolation is safe.
async fn pending_tx(repo: &RepoInstance) -> Result<(TxContext, SnapshotGuard), LogicalImportError> {
    repo.begin_tx(IsolationLevel::Snapshot)
        .await
        .map_err(|e| load(format!("cannot begin import transaction: {e}")))
}

/// Re-read and re-hash the whole input after loading; any drift from the
/// preflight prefix digest aborts the import.
async fn verify_input_unchanged(artifact: &Path, pf: &Preflight) -> Result<(), LogicalImportError> {
    let root = artifact.to_owned();
    let report = tokio::task::spawn_blocking(move || verify_dump_file(&root))
        .await
        .map_err(|e| load(format!("re-verification join failed: {e}")))?
        .map_err(|e| load(format!("artifact changed during import: {e}")))?;
    if report.prefix_sha256 != pf.report.prefix_sha256 {
        return Err(LogicalImportError::InputChanged);
    }
    Ok(())
}

fn load(message: String) -> LogicalImportError {
    LogicalImportError::Load(message)
}

fn artifact_err(
    e: shamir_sync::replication_seed::SeedError,
    cancel: &CancellationToken,
) -> LogicalImportError {
    if cancel.is_cancelled() {
        LogicalImportError::Cancelled
    } else {
        LogicalImportError::Artifact(e)
    }
}
