//! Definitions before records: format-stamp the stage like a fresh boot,
//! open the engine inside the stage, mint disabled identities, create the
//! database/repositories/tables with their exported settings, then stream
//! the records — through a fixed pool of loader workers over bounded chunk
//! channels (`load/parallel.rs`) or, when a test commit
//! boundary is armed, through the serial path, which commits each finished
//! repository before continuing and keeps boundary positions deterministic.
//! The per-record machinery lives in `load/record.rs` and is shared by both
//! paths.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use shamir_db::access::{principal64, Actor, ResourceMeta, ResourcePath};
use shamir_db::engine::repo::{to_mvcc_retention, BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::InternerManager;
use shamir_db::{ShamirDb, SystemStoreConfig};
use shamir_server_security::user_directory::FjallUserDirectory;
use shamir_sync::backup::open_source_file;
use shamir_sync::format_stamp::{check_data_dir, EpochPolicy, IgnoreSet, StampMode};
use shamir_sync::replication_seed::{
    verify_dump_file, DumpReader, PortableItem, RepositoryEngine, RepositoryItem, TableItem,
};
use tokio_util::sync::CancellationToken;

use super::super::super::buffer_settings;
use super::super::driver::{phase, phase_begin};
use super::super::error::LogicalImportError;
use super::super::reader::CancelledRead;
use super::super::LogicalImportArgs;
use super::parallel;
use super::preflight::Preflight;
use super::record::{self, CommitBoundary, LoadContext};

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
    /// Peak of projected bytes held in producer-side repository buffers.
    pub(crate) peak_unsent_bytes: u64,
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
    fault: Option<String>,
) -> Result<Loaded, LogicalImportError> {
    if cancel.is_cancelled() {
        return Err(LogicalImportError::Cancelled);
    }
    let init_started = phase_begin("init");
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

    let definitions_started = phase_begin("definitions");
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
    restore_access(&home, &db_name, pf, &user_ids).await?;
    phase(
        "definitions",
        definitions_started,
        &format!(
            "repositories={} tables={} access_settings={}",
            pf.repos.len(),
            pf.tables.len(),
            pf.access.len()
        ),
    );
    let cap_bytes = boundary
        .as_ref()
        .filter(|boundary| boundary.is_armed())
        .map_or(record::RECORD_TX_MAX_BYTES, |boundary| boundary.cap_bytes());
    let (records, interners, tx_commits, peak_staged_bytes, peak_unsent_bytes) = load_records(
        &home,
        &db_name,
        artifact,
        cancel,
        boundary.as_ref(),
        cap_bytes,
        fault,
    )
    .await?;

    let persist_started = phase_begin("interner_persist");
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

    let reverify_started = phase_begin("input_reverify");
    verify_input_unchanged(artifact, pf).await?;
    phase("input_reverify", reverify_started, "");

    Ok(Loaded {
        home,
        db_name,
        owner_ids,
        records,
        tx_commits,
        peak_staged_bytes,
        peak_unsent_bytes,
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

/// Exported modes and server-wide access entries. Runs once every definition
/// exists, so no restored restriction can block the load.
async fn restore_access(
    home: &ShamirDb,
    db_name: &str,
    pf: &Preflight,
    user_ids: &BTreeMap<String, [u8; 16]>,
) -> Result<(), LogicalImportError> {
    let database = &pf.database;
    let mut definitions = vec![(
        ResourcePath::database(db_name),
        &database.owner,
        database.mode,
    )];
    for item in pf.repos.values() {
        let path = ResourcePath::store(db_name, &item.name);
        definitions.push((path, &item.owner, item.mode));
    }
    for item in pf.tables.values() {
        let path = ResourcePath::table(db_name, &item.repository, &item.name);
        definitions.push((path, &item.owner, item.mode));
    }
    for (path, owner, mode) in definitions {
        let owner = actor_for(owner.as_deref(), user_ids)?;
        // Creation already stored the private default.
        let created = ResourceMeta::owned_enforced(owner);
        if mode != created.mode {
            set_meta(home, &path, ResourceMeta { mode, ..created }).await?;
        }
    }
    for setting in &pf.access {
        let meta = ResourceMeta {
            owner: actor_for(setting.owner.as_deref(), user_ids)?,
            group: None,
            mode: setting.mode,
        };
        set_meta(home, &setting.path(), meta).await?;
    }
    Ok(())
}

async fn set_meta(
    home: &ShamirDb,
    path: &ResourcePath,
    meta: ResourceMeta,
) -> Result<(), LogicalImportError> {
    home.set_resource_meta(path, &meta)
        .await
        .map_err(|e| load(format!("cannot restore the access entry of {path}: {e}")))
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
    // Before the records load, so that they are written under the policy.
    if let Some(retention) = &item.retention {
        table
            .set_retention(to_mvcc_retention(retention))
            .await
            .map_err(|e| {
                load(format!(
                    "cannot set history retention for '{}/{}': {e}",
                    item.repository, item.name
                ))
            })?;
    }
    let Some(buffer) = buffer_settings::from_dump(item.buffer_ttl_ms, item.buffer_settings)
        .map_err(|e| load(format!("table '{}/{}': {e}", item.repository, item.name)))?
    else {
        return Ok(());
    };
    table.set_buffer_config(&buffer).await.map_err(|e| {
        load(format!(
            "cannot set the buffer configuration for '{}/{}': {e}",
            item.repository, item.name
        ))
    })
}

/// Stream the Records section through `TableManager::set_tx` inside one
/// per-repo transaction per [`record::RECORDS_PER_TX`] records or
/// [`record::RECORD_TX_MAX_BYTES`] staged bytes, carrying the exact exported
/// 16-byte raw key and the converted value. Parallel mode (no armed test
/// boundary) runs a fixed pool of loader workers (see
/// `parallel::MAX_LOADER_WORKERS`); the armed-boundary mode
/// keeps the fully serial path for deterministic positions. Returns the
/// record count, the per-repo interners (their final persist runs in `run`)
/// and the attempt's commit/peak counters. Prints the `record_load` phase
/// line on BOTH success and failure/cancel exit paths.
async fn load_records(
    home: &ShamirDb,
    db_name: &str,
    artifact: &Path,
    cancel: &CancellationToken,
    boundary: Option<&CommitBoundary>,
    cap_bytes: u64,
    fault: Option<String>,
) -> Result<(u64, BTreeMap<String, InternerManager>, u64, u64, u64), LogicalImportError> {
    let started = phase_begin("record_load");
    let armed = boundary.is_some_and(|boundary| boundary.is_armed());
    let (result, serial_stats) = if armed {
        let mut context = LoadContext::new(boundary, cap_bytes);
        let result = load_records_serial(home, db_name, artifact, cancel, &mut context)
            .await
            .map(|(records, interners, _peak_open_transactions)| {
                (
                    records,
                    interners,
                    context.stats.tx_commits,
                    context.stats.peak_staged_bytes,
                    0,
                )
            });
        let stats = (
            context.stats.records,
            context.stats.tx_commits,
            context.stats.peak_staged_bytes,
            0,
        );
        (result, Some(stats))
    } else {
        let result = parallel::run(home, db_name, artifact, cancel, cap_bytes, fault)
            .await
            .map(|load| {
                (
                    load.records,
                    load.interners,
                    load.tx_commits,
                    load.peak_staged_bytes,
                    load.peak_unsent_bytes,
                )
            });
        // A parallel failure means the worker counters were never collected;
        // they are reported as unavailable, not as zero work.
        (result, None)
    };
    let (outcome, counters) = match &result {
        Ok((records, _, commits, peak, unsent)) => {
            ("ok", Some((*records, *commits, *peak, *unsent)))
        }
        Err(LogicalImportError::Cancelled) => ("cancelled", serial_stats),
        Err(_) => ("error", serial_stats),
    };
    phase(
        "record_load",
        started,
        &format!(
            "{} outcome={} mode={}",
            counter_fields(counters),
            outcome,
            if armed { "serial" } else { "parallel" }
        ),
    );
    result
}

/// The `record_load` counter fields. `None` means the counters of the failed
/// parallel attempt were never collected (each worker only saw its own
/// share), so they are marked unavailable instead of implying zero work. The
/// serial path owns the single attempt context and always reports its
/// partial counts.
fn counter_fields(counters: Option<(u64, u64, u64, u64)>) -> String {
    match counters {
        Some((records, commits, peak_bytes, peak_unsent_bytes)) => format!(
            "records={records} commits={commits} peak_bytes={peak_bytes} \
             peak_unsent_bytes={peak_unsent_bytes}"
        ),
        None => "records=unavailable commits=unavailable peak_bytes=unavailable \
                 peak_unsent_bytes=unavailable"
            .to_string(),
    }
}

#[cfg(test)]
pub(super) fn counter_fields_for_test(counters: Option<(u64, u64, u64, u64)>) -> String {
    counter_fields(counters)
}

/// The original fully serial record-load path, retained for the armed test
/// boundary: one artifact cursor, one shared context, deterministic commit
/// positions. A repository's tail is committed before the first row
/// of the next repository is staged, so only one repository transaction stays
/// open at a time.
async fn load_records_serial(
    home: &ShamirDb,
    db_name: &str,
    artifact: &Path,
    cancel: &CancellationToken,
    context: &mut LoadContext<'_>,
) -> Result<(u64, BTreeMap<String, InternerManager>, usize), LogicalImportError> {
    let db = home
        .get_db(db_name)
        .ok_or_else(|| load("database disappeared during load".to_string()))?;
    let file = open_source_file(artifact)?;
    let mut reader = DumpReader::new(CancelledRead::new(file, cancel.clone()))
        .map_err(|e| record::artifact_err(e, cancel))?;
    let mut caches = record::LoadCaches::default();
    let mut peak_open_transactions = 0;
    loop {
        let started = Instant::now();
        let result = reader.next_item();
        context.timings.read_ms += started.elapsed();
        match result.map_err(|e| record::artifact_err(e, cancel))? {
            Some(PortableItem::Record(record)) => {
                if let Some(previous) = caches
                    .txs
                    .keys()
                    .next()
                    .filter(|previous| previous.as_str() != record.repository.as_str())
                    .cloned()
                {
                    record::commit_remaining(&previous, &mut caches, context, cancel).await?;
                }
                let position = context.stats.records + 1;
                record::load_record(&db, record, &mut caches, cancel, context, position).await?;
                peak_open_transactions = peak_open_transactions.max(caches.txs.len());
            }
            Some(_) => continue,
            None => break,
        }
    }
    let repos: Vec<String> = caches.txs.keys().cloned().collect();
    for name in repos {
        record::commit_remaining(&name, &mut caches, context, cancel).await?;
    }
    Ok((
        context.stats.records,
        caches.interners,
        peak_open_transactions,
    ))
}

#[cfg(test)]
pub(super) async fn load_records_serial_for_test(
    home: &ShamirDb,
    db_name: &str,
    artifact: &Path,
    cancel: &CancellationToken,
    context: &mut LoadContext<'_>,
) -> Result<(u64, BTreeMap<String, InternerManager>, usize), LogicalImportError> {
    load_records_serial(home, db_name, artifact, cancel, context).await
}

fn load(message: String) -> LogicalImportError {
    LogicalImportError::Load(message)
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
