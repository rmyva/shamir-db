//! Parallel export unit tests (task #2201): the bounded run-ahead queue, the
//! cross-chunk ordered merge with its duplicate refusal, and chunk-size
//! invariance (byte identity) of the record section against a real snapshot.

use std::fs::{self, File};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use shamir_db::engine::db_instance::logical_export::{LogicalExport, MaintenanceGate};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::{DbError, ShamirDb, SystemStoreConfig};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::{doc, write};
use shamir_sync::replication_seed::{
    DumpReader, DumpScope, DumpWriter, EncryptionMode, LogicalDumpHeader, LogicalValue,
    PortableItem, RecordItem, RepositoryVersion, SectionInventory, SectionKind, SeedError,
};
use shamir_types::types::value::QueryValue;
use tokio_util::sync::CancellationToken;

use super::super::driver::{dump_table_records, ExportObserver, ExportProgress, RecordExportArgs};
use super::super::progress::{byte_counter, CheckedIo};
use super::super::sorting::{next_item, spawn_chunk_sorter, ChunkMerger, ChunkQueue};

const RECORDS_ROWS: u32 = 30;

/// Skewed fixture: one padded binary row every fifth insert.
async fn fixture(root: &Path) -> ShamirDb {
    let home = ShamirDb::init(SystemStoreConfig::Fjall(root.join("shamir_db_meta.redb")))
        .await
        .unwrap();
    home.create_db("app").await.unwrap();
    home.add_repo(
        "app",
        RepoConfig::new("main", BoxRepoFactory::fjall_raw(root.join("data"))),
    )
    .await
    .unwrap();
    home.add_table("app", "main", "rows", false).await.unwrap();
    let scope = main_scope(&home).await;
    let mut batch = Batch::new();
    batch.scopes([scope.1.clone()]);
    for i in 0..RECORDS_ROWS {
        let row = if i % 5 == 0 {
            doc! { "i" => i as i64, "pad" => QueryValue::Bin(vec![i as u8; 4096]) }
        } else {
            doc! { "i" => i as i64 }
        };
        batch
            .try_insert(
                format!("put_{i:03}"),
                write::Insert::with_repo("main", "rows").row(row),
                scope.0.as_ref(),
            )
            .expect("insert builder");
    }
    home.execute("app", &batch.build()).await.unwrap();
    home.flush_all_waiting().await.unwrap();
    home.check_seed_catalogue().await.unwrap();
    home
}

/// Live dictionary resolver (`main.rows` fields) and scope fence for the
/// fixture repo, built the public write-admission way.
async fn main_scope(
    home: &ShamirDb,
) -> (
    std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
    shamir_query_types::read::ScopeTable,
) {
    use shamir_query_builder::dict::LocalFieldDictionary;
    use shamir_query_types::read::FieldId;
    let db = home.get_db("app").expect("db exists");
    let repo = db.get_repo("main").expect("repo exists");
    let permit = repo.write_domain().admit().await.expect("write admission");
    let fence = repo
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = repo.repo_interner().await.expect("repo interner");
    let interner = mgr.get().await.expect("interner");
    let mut dict = LocalFieldDictionary::new();
    for field in ["i", "pad"] {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("interner touch {field:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("nonzero field id");
        dict.touch(field, id).expect("dictionary touch failed");
    }
    let scope = shamir_query_types::read::ScopeTable {
        repo: "main".to_string(),
        incarnation: fence.incarnation.to_vec(),
    };
    (std::rc::Rc::new(dict), scope)
}

struct NopObserver;

impl ExportObserver for NopObserver {
    fn on_export_progress(&self, _event: ExportProgress) {}
}

fn raw(key: u8) -> Vec<u8> {
    (0..15).map(|_| 0_u8).chain(std::iter::once(key)).collect()
}

fn record(key: u8) -> (Vec<u8>, PortableItem) {
    let raw_key = raw(key);
    (
        raw_key.clone(),
        PortableItem::Record(RecordItem {
            repository: "main".into(),
            table: "rows".into(),
            raw_key,
            value: LogicalValue::Bin(vec![key]),
        }),
    )
}

fn emitted_keys(items: &[PortableItem]) -> Vec<Vec<u8>> {
    items
        .iter()
        .map(|item| match item {
            PortableItem::Record(record) => record.raw_key.clone(),
            other => panic!("unexpected item {other:?}"),
        })
        .collect()
}

/// RED: a collector that submits every chunk before joining any would run
/// all four workers concurrently; the queue must hold the run-ahead at two
/// while still delivering the outputs via `pop` in strict submission order.
#[tokio::test]
async fn chunk_queue_bounds_run_ahead_and_collects_in_submission_order() {
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let mut queue = ChunkQueue::new(2);
    let mut outputs = Vec::new();
    for index in 0..4_u64 {
        let active = active.clone();
        let max_active = max_active.clone();
        let finished = queue
            .submit(|| {
                tokio::spawn(async move {
                    let seen = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max_active.fetch_max(seen, Ordering::SeqCst);
                    tokio::task::yield_now().await;
                    tokio::task::yield_now().await;
                    active.fetch_sub(1, Ordering::SeqCst);
                    Ok(index)
                })
            })
            .await
            .unwrap();
        // A full queue hands back the oldest finished output at submission.
        outputs.extend(finished);
    }
    while let Some(output) = queue.pop().await.unwrap() {
        outputs.push(output);
    }
    assert_eq!(outputs, vec![0_u64, 1, 2, 3]);
    assert!(
        max_active.load(Ordering::SeqCst) <= 2,
        "run-ahead bound exceeded: {} workers were live at once",
        max_active.load(Ordering::SeqCst)
    );
}

/// RED: a collector that retained every completed chunk until EOF kept the
/// whole table's sorted outputs in memory. `submit` must hand back the
/// displaced worker's output as soon as the run-ahead bound is hit, and
/// `pop` must then deliver every remaining output exactly once, in
/// submission order, with the in-flight bound still held.
#[tokio::test]
async fn chunk_queue_retains_every_output_beyond_the_limit() {
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    const LIMIT: usize = 2;
    const CHUNKS: usize = 9;
    let mut queue = ChunkQueue::new(LIMIT);
    let mut displaced = Vec::new();
    for index in 0..CHUNKS as u64 {
        let active = active.clone();
        let max_active = max_active.clone();
        if let Some(output) = queue
            .submit(|| {
                tokio::spawn(async move {
                    let seen = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max_active.fetch_max(seen, Ordering::SeqCst);
                    tokio::task::yield_now().await;
                    tokio::task::yield_now().await;
                    active.fetch_sub(1, Ordering::SeqCst);
                    Ok(index)
                })
            })
            .await
            .unwrap()
        {
            displaced.push(output);
        }
    }
    let mut outputs = displaced;
    while let Some(output) = queue.pop().await.unwrap() {
        outputs.push(output);
    }
    assert_eq!(
        outputs,
        (0..CHUNKS as u64).collect::<Vec<u64>>(),
        "a chunk beyond the run-ahead bound was dropped or reordered"
    );
    assert!(
        max_active.load(Ordering::SeqCst) <= LIMIT,
        "run-ahead bound exceeded: {} workers were live at once",
        max_active.load(Ordering::SeqCst)
    );
}

/// RED: concatenating the sorted chunk files in chunk order would emit
/// 0x00,0x30,0x60,0x10,... — the progressive merger must absorb the chunks
/// one at a time, as each completes, and fold them into the global raw-key
/// order the serial single-sorter export produces (the source cursor order
/// is not canonical, so direct ordered emission is impossible).
#[tokio::test]
async fn chunk_merge_interleaves_chunk_files_in_raw_key_order() {
    let dir = tempfile::tempdir().unwrap();
    let merge_dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let early = vec![record(0x00), record(0x30), record(0x60)];
    let late = vec![record(0x10), record(0x40), record(0x70)];
    let mut queue = ChunkQueue::new(2);
    let mut merger = ChunkMerger::new(merge_dir.path());
    for rows in [early, late] {
        if let Some(chunk) = queue
            .submit(|| spawn_chunk_sorter(dir.path().to_path_buf(), rows, cancel.clone()))
            .await
            .unwrap()
        {
            merger.absorb(chunk, &cancel).await.unwrap();
        }
    }
    while let Some(chunk) = queue.pop().await.unwrap() {
        merger.absorb(chunk, &cancel).await.unwrap();
    }
    let mut items = Vec::new();
    let mut file = merger
        .finish(&cancel)
        .await
        .unwrap()
        .expect("chunks merged");
    while let Some(item) = next_item(&mut file).unwrap() {
        items.push(item);
    }
    assert_eq!(
        emitted_keys(&items),
        vec![
            raw(0x00),
            raw(0x10),
            raw(0x30),
            raw(0x40),
            raw(0x60),
            raw(0x70)
        ]
    );
}

/// RED: a duplicate raw key split across two chunks must be refused by the
/// progressive merger — a chunked exporter without this check would
/// silently emit both frames where the serial exporter refuses the dump
/// outright.
#[tokio::test]
async fn chunk_merge_refuses_a_duplicate_key_straddling_chunk_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let merge_dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let first = vec![record(0x10)];
    let second = vec![record(0x20), record(0x10)];
    let mut queue = ChunkQueue::new(2);
    let mut merger = ChunkMerger::new(merge_dir.path());
    let mut error = None;
    for rows in [first, second] {
        if let Some(chunk) = queue
            .submit(|| spawn_chunk_sorter(dir.path().to_path_buf(), rows, cancel.clone()))
            .await
            .unwrap()
        {
            if let Err(candidate) = merger.absorb(chunk, &cancel).await {
                error = Some(candidate);
                break;
            }
        }
    }
    if error.is_none() {
        while let Some(chunk) = queue.pop().await.unwrap() {
            if let Err(candidate) = merger.absorb(chunk, &cancel).await {
                error = Some(candidate);
                break;
            }
        }
    }
    let error = match error {
        Some(error) => error,
        None => merger.finish(&cancel).await.unwrap_err(),
    };
    assert!(error.to_string().contains("duplicate"), "{error:#}");
    queue.discard().await;
}

fn seed(error: SeedError) -> DbError {
    DbError::Validation(format!("{error}"))
}

/// Open the writer at the records section: every earlier section is empty
/// and closed, as the container requires its fixed section order.
fn open_records_section(writer: &mut DumpWriter<CheckedIo<File>>) -> Result<(), DbError> {
    for section in SectionKind::ORDERED {
        writer.start_section(section).map_err(seed)?;
        if section == SectionKind::Records {
            return Ok(());
        }
        writer.end_section().map_err(seed)?;
    }
    Ok(())
}

/// Close the records section and the empty sections after it.
fn close_after_records(writer: &mut DumpWriter<CheckedIo<File>>) -> Result<(), DbError> {
    writer.end_section().map_err(seed)?;
    for section in SectionKind::ORDERED
        .into_iter()
        .skip_while(|section| *section != SectionKind::Records)
        .skip(1)
    {
        writer.start_section(section).map_err(seed)?;
        writer.end_section().map_err(seed)?;
    }
    Ok(())
}

fn header() -> LogicalDumpHeader {
    LogicalDumpHeader {
        format_version: 1,
        required_features: vec![],
        source_storage_epoch: None,
        application_schema_version: None,
        snapshot_instant: 0,
        repository_versions: vec![RepositoryVersion {
            repository: "main".into(),
            version: 0,
        }],
        scope: DumpScope {
            repository: Some("main".into()),
            table: Some("rows".into()),
            schema_only: false,
            include_artifacts: false,
        },
        encryption: EncryptionMode::None,
        sections: SectionKind::ORDERED
            .into_iter()
            .map(|section| SectionInventory {
                section,
                expected_items: (section == SectionKind::End).then_some(0),
            })
            .collect(),
    }
}

/// Dump the snapshot's record section once with the given chunk limits and
/// return the raw container bytes (identical header, so identical bytes
/// means identical record frames).
async fn dump_records_once(
    reader: &LogicalExport<'_>,
    stage: &Path,
    cancel: &CancellationToken,
    chunk_records: usize,
    chunk_bytes: usize,
    name: &str,
) -> Result<Vec<u8>, DbError> {
    let path = stage.join(name);
    let counter = byte_counter();
    let deadline = CheckedIo::<File>::deadline();
    let file = File::create(&path)?;
    let mut writer = DumpWriter::new(
        CheckedIo::with_counter(file, cancel, deadline, counter.clone()),
        header(),
    )
    .map_err(seed)?;
    open_records_section(&mut writer)?;
    dump_table_records(
        reader,
        "main",
        "rows",
        &mut writer,
        RecordExportArgs {
            stage,
            counter: &counter,
            observer: &NopObserver,
            cancel,
            chunk_records,
            chunk_bytes,
        },
    )
    .await
    .map_err(|error| DbError::Validation(format!("{error:#}")))?;
    close_after_records(&mut writer)?;
    let (file, _) = writer.finish().map_err(seed)?.into_parts();
    file.sync_all()?;
    drop(file);
    fs::read(&path).map_err(|e| DbError::Validation(format!("{e}")))
}

/// Chunk-size invariance: exporting the SAME snapshot with one giant chunk
/// (the serial single-sorter shape) and with one-row chunks (maximum
/// chunking, many workers, k-way merge) must produce byte-identical
/// record frames.
#[tokio::test]
async fn chunked_record_export_is_byte_identical_to_the_single_chunk_export() {
    let dir = tempfile::tempdir().unwrap();
    let home = fixture(dir.path()).await;
    let stage = tempfile::tempdir().unwrap();
    let gate = MaintenanceGate::default();
    let cancel = CancellationToken::new();
    let stage_path = stage.path().to_path_buf();
    let dumps = gate
        .with_freeze(move |guard| {
            Box::pin(async move {
                let db = home
                    .get_db("app")
                    .ok_or_else(|| DbError::NotFound("app".into()))?;
                let reader = home
                    .system_store()
                    .capture_logical_export(&db, guard)
                    .await?;
                let whole = dump_records_once(
                    &reader,
                    &stage_path,
                    &cancel,
                    usize::MAX,
                    usize::MAX,
                    "whole.mpack",
                )
                .await?;
                let split =
                    dump_records_once(&reader, &stage_path, &cancel, 1, 1, "split.mpack").await?;
                Ok((whole, split))
            })
        })
        .await
        .unwrap();
    let (whole, split) = dumps;
    assert_eq!(whole, split, "chunking changed the record frames");
    // Non-vacuousness: neither dump may have silently dropped snapshot rows
    // (e.g. the tail of a partially consumed source page). Read every record
    // item back out of the chunked artifact and require the complete source
    // row set, each exactly once.
    let mut keys = emitted_keys(&read_records(&split));
    assert_eq!(
        keys.len(),
        RECORDS_ROWS as usize,
        "the chunked export emitted {} rows for a {}-row snapshot",
        keys.len(),
        RECORDS_ROWS
    );
    keys.sort();
    keys.dedup();
    assert_eq!(
        keys.len(),
        RECORDS_ROWS as usize,
        "the chunked export emitted duplicate or missing rows"
    );
    assert_eq!(
        emitted_keys(&read_records(&whole)),
        emitted_keys(&read_records(&split))
    );
}

/// Every record item in a dumped container, in frame order.
fn read_records(dump: &[u8]) -> Vec<PortableItem> {
    let mut reader = DumpReader::new(dump).expect("dump container opens");
    let mut records = Vec::new();
    while let Some(item) = reader.next_item().expect("dump container verifies") {
        if let PortableItem::Record(_) = &item {
            records.push(item);
        }
    }
    records
}

fn chunk_sort_dirs(stage: &Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(stage)
        .expect("stage directory is readable")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.starts_with("chunk-sort-"))
                .unwrap_or(false)
        })
        .collect()
}

/// RED: the early `?` exits in the record read/projection loop dropped the
/// `ChunkQueue` (and with it every Tokio `JoinHandle`) as soon as a
/// checkpoint cancellation or a projection failure surfaced, DETACHING the
/// in-flight chunk workers — they kept writing into the export stage after
/// the caller had returned and discarded it. Cancellation must now land
/// AFTER a sorter worker is live (observed via its `chunk-sort-` tempdir),
/// `dump_table_records` must return the cancellation error, and at return
/// time every worker must already be joined: no `chunk-sort-` tempdir may
/// remain under the stage.
#[tokio::test]
async fn cancellation_after_first_spawn_joins_every_chunk_worker() {
    let dir = tempfile::tempdir().unwrap();
    let home = fixture(dir.path()).await;
    let stage = tempfile::tempdir().unwrap();
    let gate = MaintenanceGate::default();
    let cancel = CancellationToken::new();
    let stage_path = stage.path().to_path_buf();
    gate.with_freeze(move |guard| {
        Box::pin(async move {
            let db = home
                .get_db("app")
                .ok_or_else(|| DbError::NotFound("app".into()))?;
            let reader = home
                .system_store()
                .capture_logical_export(&db, guard)
                .await?;
            let counter = byte_counter();
            let deadline = CheckedIo::<File>::deadline();
            let file = File::create(stage_path.join("cancel.mpack"))?;
            let mut writer = DumpWriter::new(
                CheckedIo::with_counter(file, &cancel, deadline, counter.clone()),
                header(),
            )
            .map_err(seed)?;
            open_records_section(&mut writer)?;
            // The canceller fires as soon as the FIRST sorter worker is live
            // (its tempdir appears under the stage), so the `?`-free failure
            // path runs with workers in flight. Both tasks yield at every
            // checkpoint, so this cannot deadlock on the current-thread
            // runtime.
            let watcher_cancel = cancel.clone();
            let watcher_stage = stage_path.clone();
            let watcher = tokio::spawn(async move {
                loop {
                    if !chunk_sort_dirs(&watcher_stage).is_empty() {
                        watcher_cancel.cancel();
                        return;
                    }
                    tokio::task::yield_now().await;
                }
            });
            let error = dump_table_records(
                &reader,
                "main",
                "rows",
                &mut writer,
                RecordExportArgs {
                    stage: &stage_path,
                    counter: &counter,
                    observer: &NopObserver,
                    cancel: &cancel,
                    chunk_records: 1,
                    chunk_bytes: usize::MAX,
                },
            )
            .await
            .expect_err("cancellation must fail the record export");
            watcher.await.unwrap();
            let _message = format!("{error:#}");
            assert!(
                chunk_sort_dirs(&stage_path).is_empty(),
                "chunk sorter workers still hold stage tempdirs after the \
                 export returned: they were not joined"
            );
            Ok::<(), DbError>(())
        })
    })
    .await
    .unwrap();
}
