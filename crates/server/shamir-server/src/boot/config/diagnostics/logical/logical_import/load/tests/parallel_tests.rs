//! Parallel record-load unit tests: the load-phase order/duplicate refusal
//! that spans chunk boundaries (task #2201).

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::{ShamirDb, SystemStoreConfig};
use shamir_sync::replication_seed::{
    DatabaseItem, DumpScope, DumpWriter, Durability, EncryptionMode, LogicalDumpHeader,
    LogicalValue, PortableItem, RecordItem, RepositoryEngine, RepositoryItem, RepositoryVersion,
    SectionInventory, SectionKind, TableItem,
};
use shamir_types::types::record_id::RecordId;
use tokio_util::sync::CancellationToken;

use super::super::super::LogicalImportError;
use super::super::parallel::{
    chunks_in_flight_for_test, logical_value_bytes_for_test, max_unsent_bytes_for_test,
    record_item_bytes_for_test, run_inner_for_test, ActiveNames, RunCounters,
};
use super::super::record::{check_record_order, LoadContext};
use super::super::stage_load::{counter_fields_for_test, load_records_serial_for_test};

fn key(seed: u8) -> Vec<u8> {
    // 16-byte record ids whose low byte carries the ordering; the leading
    // bytes stand in for the big-endian timestamp prefix.
    let mut key = vec![0_u8; 16];
    key[15] = seed;
    key
}

/// RED: a duplicate raw key repeated in a LATER chunk must be refused. The
/// counterfactual is a per-chunk check — a check whose state resets at every
/// chunk boundary accepts both chunks here (demonstrated explicitly below),
/// so only the stream-spanning state in `LoadCaches` can catch the straddle.
#[test]
fn duplicate_key_in_a_later_chunk_is_refused() {
    let mut stream = std::collections::BTreeMap::new();
    check_record_order(&mut stream, "main", "rows", &key(1)).unwrap();
    check_record_order(&mut stream, "main", "rows", &key(2)).unwrap();
    let error = check_record_order(&mut stream, "main", "rows", &key(2)).unwrap_err();
    match error {
        LogicalImportError::DuplicateRecordKey {
            repository,
            table,
            raw_key_len,
            ..
        } => {
            assert_eq!(repository, "main");
            assert_eq!(table, "rows");
            assert_eq!(raw_key_len, 16);
        }
        other => panic!("expected the duplicate-key refusal, got {other:?}"),
    }
    // The counterfactual: per-chunk state (fresh map for the second chunk)
    // happily accepts the same duplicate.
    let mut per_chunk = std::collections::BTreeMap::new();
    assert!(check_record_order(&mut per_chunk, "main", "rows", &key(2)).is_ok());
}

/// RED: an out-of-order key in a later chunk (smaller than the highest key
/// of earlier chunks) is refused; a strictly increasing stream across many
/// chunk boundaries is accepted.
#[test]
fn out_of_order_key_across_chunk_boundary_is_refused_and_ascending_passes() {
    let mut stream = std::collections::BTreeMap::new();
    for seed in [1_u8, 5, 9] {
        check_record_order(&mut stream, "cold", "events", &key(seed)).unwrap();
    }
    let error = check_record_order(&mut stream, "cold", "events", &key(3)).unwrap_err();
    match error {
        LogicalImportError::OutOfOrderRecordKey { table, .. } => assert_eq!(table, "events"),
        other => panic!("expected the out-of-order refusal, got {other:?}"),
    }
    let mut ascending = std::collections::BTreeMap::new();
    for seed in 1_u8..=64 {
        check_record_order(&mut ascending, "bulk", "many", &key(seed)).unwrap();
    }
}

/// Different tables (and repositories) keep independent order state: the
/// dump interleaves tables sequentially, so a new table's first chunk starts
/// fresh and never collides with the previous table's keys.
#[test]
fn order_state_is_per_table() {
    let mut stream = std::collections::BTreeMap::new();
    check_record_order(&mut stream, "main", "rows", &key(9)).unwrap();
    check_record_order(&mut stream, "main", "users", &key(1)).unwrap();
    check_record_order(&mut stream, "cold", "events", &key(9)).unwrap();
}

#[test]
fn logical_value_accounting_covers_every_variant_and_nested_lengths() {
    let variants = [
        LogicalValue::Null,
        LogicalValue::Bool(true),
        LogicalValue::Int(1),
        LogicalValue::F64(1.0_f64.to_bits()),
        LogicalValue::Decimal {
            coefficient: 1,
            scale: 0,
            negative: false,
        },
        LogicalValue::Big("9".repeat(4096)),
        LogicalValue::Str("s".repeat(4096)),
        LogicalValue::Bin(vec![0; 4096]),
        LogicalValue::List(vec![LogicalValue::Bin(vec![0; 128])]),
        LogicalValue::Set(vec![LogicalValue::Big("8".repeat(128))]),
        LogicalValue::Map(vec![(
            "nested-key".into(),
            LogicalValue::List(vec![LogicalValue::Set(vec![LogicalValue::Str(
                "nested-value".repeat(16),
            )])]),
        )]),
    ];
    for value in &variants {
        assert!(logical_value_bytes_for_test(value) > 0, "{value:?}");
    }
    let large_accounted = logical_value_bytes_for_test(&variants[5]);
    assert!(large_accounted >= "9".repeat(4096).len());
    assert!(
        logical_value_bytes_for_test(&variants[8])
            > logical_value_bytes_for_test(&LogicalValue::List(Vec::new()))
    );
    assert!(
        logical_value_bytes_for_test(&variants[9])
            > logical_value_bytes_for_test(&LogicalValue::Set(vec![LogicalValue::Null]))
    );
    assert!(
        logical_value_bytes_for_test(&variants[10])
            > logical_value_bytes_for_test(&LogicalValue::Map(Vec::new()))
    );

    let item = |raw_key| RecordItem {
        repository: "main".into(),
        table: "rows".into(),
        raw_key,
        value: LogicalValue::Null,
    };
    assert_eq!(
        record_item_bytes_for_test(&item(vec![0; 16]))
            - record_item_bytes_for_test(&item(Vec::new())),
        16,
        "raw key bytes are charged"
    );
}

#[tokio::test]
async fn unsent_buffer_budget_bounds_many_repository_remainders() {
    // Each remainder stays below one chunk, all together exceed the budget.
    // Every repository is an on-disk store: 128 of them took over 500 s on a
    // busy Windows runner.
    const REPOSITORIES: usize = 16;
    const RECORDS_PER_REPOSITORY: usize = 96;
    const VALUE_BYTES: usize = 16 * 1024;
    let root = tempfile::tempdir().unwrap();
    let repositories: Vec<String> = (0..REPOSITORIES)
        .map(|index| format!("r{index:03}"))
        .collect();
    let all_remainders_bytes =
        REPOSITORIES * RECORDS_PER_REPOSITORY * (VALUE_BYTES + 64 + 16 + 4 + 8);
    assert!(all_remainders_bytes > max_unsent_bytes_for_test());
    let home = import_home(root.path(), &repositories).await;
    let artifact = write_records(
        root.path(),
        &repositories,
        RECORDS_PER_REPOSITORY,
        VALUE_BYTES,
        None,
    );
    let counters = RunCounters::default();

    let loaded = run_inner_for_test(
        &home,
        "app",
        &artifact,
        &CancellationToken::new(),
        32 * 1024 * 1024,
        None,
        &counters,
    )
    .await
    .unwrap();
    assert_eq!(
        loaded.records,
        (REPOSITORIES * RECORDS_PER_REPOSITORY) as u64,
        "all small repository records loaded"
    );
    let flush_visits = counters.flush_visits.load(Ordering::Relaxed);
    assert!(
        (1..=REPOSITORIES as u64).contains(&flush_visits),
        "flush visits {flush_visits} outside 1..={REPOSITORIES}"
    );
    assert!(
        loaded.peak_unsent_bytes <= max_unsent_bytes_for_test() as u64,
        "unsent peak {} exceeds budget {}",
        loaded.peak_unsent_bytes,
        max_unsent_bytes_for_test()
    );
    let large_root = tempfile::tempdir().unwrap();
    let large_repositories = &repositories[..1];
    let large_home = import_home(large_root.path(), large_repositories).await;
    let large_value = LogicalValue::Set(vec![LogicalValue::Big("7".repeat(16 * 1024))]);
    let large_item = RecordItem {
        repository: repositories[0].clone(),
        table: "rows".into(),
        raw_key: vec![0; 16],
        value: large_value.clone(),
    };
    let large_path = write_records(
        large_root.path(),
        large_repositories,
        1,
        0,
        Some(large_value),
    );
    let large_counters = RunCounters::default();
    let large_loaded = run_inner_for_test(
        &large_home,
        "app",
        &large_path,
        &CancellationToken::new(),
        32 * 1024 * 1024,
        None,
        &large_counters,
    )
    .await
    .unwrap();
    assert!(
        large_loaded.peak_unsent_bytes >= record_item_bytes_for_test(&large_item) as u64,
        "Set/Big content must be included in the peak pending-byte counter"
    );
    let large_db = large_home.get_db("app").unwrap();
    let large_table = large_db.get_table(&repositories[0], "rows").await.unwrap();
    assert_eq!(large_table.count().await.unwrap(), 1);
    let db = home.get_db("app").unwrap();
    for repository in &repositories {
        let table = db.get_table(repository, "rows").await.unwrap();
        assert_eq!(table.count().await.unwrap(), RECORDS_PER_REPOSITORY);
        for ordinal in 0..RECORDS_PER_REPOSITORY {
            let mut raw_key = vec![0; 16];
            raw_key[8..].copy_from_slice(&(ordinal as u64).to_be_bytes());
            table
                .get(RecordId(raw_key.try_into().unwrap()))
                .await
                .unwrap();
        }
    }
}

/// Repository switches send each previous tail and commit it before the
/// assigned worker starts another repository; complete-chunk and EOF tails
/// each appear exactly once in the dispatch trace. Twelve repositories with
/// ten rows each check all rows while keeping worker transaction state bounded.
#[tokio::test]
async fn repository_switches_bound_open_transactions_and_flush_exact_tail_chunks() {
    const REPOSITORIES: usize = 12;
    const RECORDS_PER_REPOSITORY: usize = 10;
    let root = tempfile::tempdir().unwrap();
    let repositories: Vec<String> = (0..REPOSITORIES)
        .map(|index| format!("repo-{index:03}"))
        .collect();
    let home = import_home(root.path(), &repositories).await;
    let artifact = write_ordered(
        root.path(),
        &repositories
            .iter()
            .map(|name| (name.as_str(), RECORDS_PER_REPOSITORY, 0))
            .collect::<Vec<_>>(),
    );
    let counters = RunCounters::default();

    let loaded = run_inner_for_test(
        &home,
        "app",
        &artifact,
        &CancellationToken::new(),
        32 * 1024 * 1024,
        None,
        &counters,
    )
    .await
    .unwrap();

    assert_eq!(
        loaded.records,
        (REPOSITORIES * RECORDS_PER_REPOSITORY) as u64
    );
    assert_eq!(loaded.tx_commits, REPOSITORIES as u64);
    let worker_txs_peak = counters.worker_txs_peak.load(Ordering::Relaxed);
    assert_eq!(
        worker_txs_peak, 1,
        "each worker must have at most one cached transaction"
    );

    let db = home.get_db("app").unwrap();
    for repository in &repositories {
        let table = db.get_table(repository, "rows").await.unwrap();
        assert_eq!(table.count().await.unwrap(), RECORDS_PER_REPOSITORY);
        for ordinal in 0..RECORDS_PER_REPOSITORY {
            let mut raw_key = vec![0; 16];
            raw_key[8..].copy_from_slice(&(ordinal as u64).to_be_bytes());
            table
                .get(RecordId(raw_key.try_into().unwrap()))
                .await
                .unwrap();
        }
    }

    let trace = { counters.chunk_trace.lock().unwrap().clone() };
    assert_eq!(trace.len(), REPOSITORIES);
    assert!(
        trace
            .iter()
            .all(|(_, rows)| *rows == RECORDS_PER_REPOSITORY),
        "every repository switch must flush exactly its ten-row tail: {trace:?}"
    );

    let serial_root = tempfile::tempdir().unwrap();
    let serial_repositories: Vec<String> = (0..REPOSITORIES)
        .map(|index| format!("serial-{index:03}"))
        .collect();
    let serial_home = import_home(serial_root.path(), &serial_repositories).await;
    let serial_artifact = write_ordered(
        serial_root.path(),
        &serial_repositories
            .iter()
            .map(|name| (name.as_str(), RECORDS_PER_REPOSITORY, 0))
            .collect::<Vec<_>>(),
    );
    let mut serial_context = LoadContext::new(None, 32 * 1024 * 1024);
    let (serial_records, _, serial_peak_open_transactions) = load_records_serial_for_test(
        &serial_home,
        "app",
        &serial_artifact,
        &CancellationToken::new(),
        &mut serial_context,
    )
    .await
    .unwrap();
    assert_eq!(
        serial_records,
        (REPOSITORIES * RECORDS_PER_REPOSITORY) as u64
    );
    assert_eq!(serial_context.stats.tx_commits, REPOSITORIES as u64);
    assert_eq!(
        serial_peak_open_transactions, 1,
        "serial repository switches must never leave more than one transaction open"
    );
    let serial_db = serial_home.get_db("app").unwrap();
    for repository in &serial_repositories {
        let table = serial_db.get_table(repository, "rows").await.unwrap();
        assert_eq!(table.count().await.unwrap(), RECORDS_PER_REPOSITORY);
        for ordinal in 0..RECORDS_PER_REPOSITORY {
            let mut raw_key = vec![0; 16];
            raw_key[8..].copy_from_slice(&(ordinal as u64).to_be_bytes());
            table
                .get(RecordId(raw_key.try_into().unwrap()))
                .await
                .unwrap();
        }
    }

    let boundary_root = tempfile::tempdir().unwrap();
    // Four workers: the fifth repository follows the full chunk on the first.
    let boundary_repositories = ["a-full", "b", "c", "d", "e-tail"].map(str::to_owned);
    let boundary_home = import_home(boundary_root.path(), &boundary_repositories).await;
    let boundary_artifact = write_ordered(
        boundary_root.path(),
        &[
            ("a-full", 256, 0),
            ("b", 1, 0),
            ("c", 1, 0),
            ("d", 1, 0),
            ("e-tail", 3, 0),
        ],
    );
    let boundary_counters = RunCounters::default();
    let boundary_loaded = run_inner_for_test(
        &boundary_home,
        "app",
        &boundary_artifact,
        &CancellationToken::new(),
        32 * 1024 * 1024,
        None,
        &boundary_counters,
    )
    .await
    .unwrap();
    assert_eq!(boundary_loaded.records, 262);
    assert_eq!(boundary_loaded.tx_commits, 5);
    assert_eq!(boundary_counters.worker_txs_peak.load(Ordering::Relaxed), 1);
    let boundary_trace = { boundary_counters.chunk_trace.lock().unwrap().clone() };
    assert_eq!(boundary_trace.len(), 5);
    assert_eq!(
        boundary_trace[0].1, 256,
        "full last chunk must not become empty/duplicate"
    );
    assert_eq!(
        boundary_trace[4].1, 3,
        "EOF must flush the final partial chunk exactly once"
    );
}

#[tokio::test]
async fn closed_worker_queue_preserves_record_too_large_cause() {
    let root = tempfile::tempdir().unwrap();
    let repositories = vec!["main".to_owned()];
    let home = import_home(root.path(), &repositories).await;
    let artifact = write_records(
        root.path(),
        &repositories,
        96,
        0,
        // Each record alone exceeds the 128 KiB transaction cap below, so the
        // first chunk fails with RecordTooLarge while ~12 more chunks (more than
        // the worker queue holds) are still being produced for the same worker.
        Some(LogicalValue::Bin(vec![0; 512 * 1024])),
    );
    let error = run_inner_for_test(
        &home,
        "app",
        &artifact,
        &CancellationToken::new(),
        128 * 1024,
        None,
        &RunCounters::default(),
    )
    .await
    .err()
    .expect("the worker's RecordTooLarge failure must surface");
    assert!(
        matches!(error, LogicalImportError::RecordTooLarge { .. }),
        "worker's typed failure must win over queue state, got {error:?}"
    );
}

/// RED (#2757): the active-name list must hold each repository at most once,
/// drop it as soon as its buffer is sent, and hand out its whole content on
/// a flush — a stale entry would make every later flush revisit blocks that
/// were already sent.
#[test]
fn active_names_stay_unique_and_leave_on_send() {
    let mut active = ActiveNames::for_test();
    // Two blocks of the same repository: still one entry.
    active.mark("main");
    active.mark("main");
    assert_eq!(active.len(), 1);
    assert!(active.contains("main"));
    // The buffer left in a chunk: the name must leave immediately.
    active.clear("main");
    assert_eq!(active.len(), 0);
    assert!(!active.contains("main"));
    // A flush takes every listed name and empties the list.
    active.mark("a");
    active.mark("b");
    let taken = active.take();
    assert_eq!(taken.len(), 2);
    assert_eq!(active.len(), 0);
}

/// RED (#2758): the projected byte threshold flushes BEFORE the incoming row
/// joins the buffer, so a single oversized row forms its own chunk directly
/// and valid sub-chunk rows are never split or lost.
#[tokio::test]
async fn oversized_row_forms_its_own_chunk_and_valid_inputs_load() {
    let root = tempfile::tempdir().unwrap();
    let repositories = vec!["main".to_owned()];
    let home = import_home(root.path(), &repositories).await;
    let artifact = write_dump(root.path(), &repositories, 3, |writer| {
        for (ordinal, value_bytes) in [
            (0, 3 * 1024 * 1024),
            (1, 3 * 1024 * 1024),
            (2, 10 * 1024 * 1024),
        ] {
            let mut raw_key = vec![0; 16];
            raw_key[8..].copy_from_slice(&(ordinal as u64).to_be_bytes());
            writer
                .write_item(&PortableItem::Record(RecordItem {
                    repository: "main".into(),
                    table: "rows".into(),
                    raw_key,
                    value: LogicalValue::Bin(vec![0; value_bytes]),
                }))
                .unwrap();
        }
    });
    let counters = RunCounters::default();
    let loaded = run_inner_for_test(
        &home,
        "app",
        &artifact,
        &CancellationToken::new(),
        32 * 1024 * 1024,
        None,
        &counters,
    )
    .await
    .unwrap();
    assert_eq!(loaded.records, 3, "all rows, including the oversized one");
    // RED (#2758): every dispatched chunk's actual projected size and row
    // count, from the per-run trace. The old append-then-flush chunking
    // would have joined the two 3 MiB rows into one ~6 MiB chunk (2 rows,
    // above the 4 MiB chunk budget) and still passed a records-only check.
    let projected = |value_bytes: usize| {
        record_item_bytes_for_test(&RecordItem {
            repository: "main".into(),
            table: "rows".into(),
            raw_key: vec![0; 16],
            value: LogicalValue::Bin(vec![0; value_bytes]),
        })
    };
    let trace = counters.chunk_trace.lock().unwrap().clone();
    let expected: [(usize, usize); 3] = [
        (projected(3 * 1024 * 1024), 1),
        (projected(3 * 1024 * 1024), 1),
        (projected(10 * 1024 * 1024), 1),
    ];
    assert_eq!(
        trace, expected,
        "each dispatched chunk must carry exactly its own rows at their \
         projected size"
    );
    let unprocessed_peak = counters.in_flight_peak.load(Ordering::Relaxed);
    assert!(
        unprocessed_peak <= chunks_in_flight_for_test() as u64,
        "one repository held {unprocessed_peak} unprocessed chunks, above the permit bound"
    );
    let oversized = RecordItem {
        repository: "main".into(),
        table: "rows".into(),
        raw_key: vec![0; 16],
        value: LogicalValue::Bin(vec![0; 10 * 1024 * 1024]),
    };
    assert!(
        loaded.peak_unsent_bytes >= record_item_bytes_for_test(&oversized) as u64,
        "the oversized row's projected bytes must have been held unsent"
    );
    let db = home.get_db("app").unwrap();
    let table = db.get_table("main", "rows").await.unwrap();
    assert_eq!(table.count().await.unwrap(), 3);
}

/// RED (#2758): with the run-ahead bound enforced, one repository streamed
/// across several full chunks completes — the demultiplexer waits on the
/// repository's permits instead of flooding the worker queue, and nothing
/// deadlocks. The peak of unprocessed chunks is taken from the independent
/// per-chunk lifecycle counters (a chunk counts from dispatch until the
/// worker drops it), so the assertion is deterministic and not derived from
/// the semaphore that enforces the same bound.
#[tokio::test]
async fn one_repository_streams_many_full_chunks_without_deadlock() {
    let root = tempfile::tempdir().unwrap();
    let repositories = vec!["main".to_owned()];
    let home = import_home(root.path(), &repositories).await;
    let artifact = write_ordered(root.path(), &[("main", 600, 16 * 1024)]);
    let counters = RunCounters::default();
    let loaded = run_inner_for_test(
        &home,
        "app",
        &artifact,
        &CancellationToken::new(),
        32 * 1024 * 1024,
        None,
        &counters,
    )
    .await
    .unwrap();
    assert_eq!(loaded.records, 600);
    assert_eq!(
        counters.active_names_peak.load(Ordering::Relaxed),
        1,
        "one repository must hold exactly one active-name entry"
    );
    // 600 records of ~16 KiB form three chunks; the demultiplexer dispatches
    // the first two without ever yielding to the worker, so both are
    // unprocessed when the third blocks on the run-ahead bound: exactly 2,
    // never 1 (a too-early release) and never more (the permit bound).
    let in_flight_peak = counters.in_flight_peak.load(Ordering::Relaxed);
    assert_eq!(
        in_flight_peak, 2,
        "the lifecycle counter must see both dispatched chunks unprocessed"
    );
    let db = home.get_db("app").unwrap();
    let table = db.get_table("main", "rows").await.unwrap();
    assert_eq!(table.count().await.unwrap(), 600);
}

/// RED-guard (#2760): when a worker dies on its typed refusal, later sends
/// into its closed queue must not mask the typed cause — the worker failure
/// found at join wins over the closed-queue message. The fixture is
/// canonically ordered (all of 'main', then all of 'second') because the dump writer refuses a descending `(repository, table, key)`
/// stream; 'main' gets well more than four chunks (150 records of 160 KiB
/// against the 4 MiB chunk budget ≈ 26 records per chunk), so the
/// demultiplexer is still holding chunks for the dead worker's repository
/// and actually sends into the closed queue.
#[tokio::test]
async fn worker_failure_beats_a_closed_queue_send_across_two_repositories() {
    let root = tempfile::tempdir().unwrap();
    let repositories = vec!["main".to_owned(), "second".to_owned()];
    let home = import_home(root.path(), &repositories).await;
    let artifact = write_ordered(
        root.path(),
        &[("main", 150, 160 * 1024), ("second", 40, 16 * 1024)],
    );
    let counters = RunCounters::default();
    let error = run_inner_for_test(
        &home,
        "app",
        &artifact,
        &CancellationToken::new(),
        128 * 1024,
        None,
        &counters,
    )
    .await
    .err()
    .expect("the worker's typed refusal must fail the attempt");
    assert!(
        matches!(error, LogicalImportError::RecordTooLarge { .. }),
        "worker typed failure must win over the closed-queue message, got {error:?}"
    );
    let closed_sends = counters.closed_sends.load(Ordering::Relaxed);
    assert!(
        closed_sends >= 1,
        "at least one chunk must actually have been sent into the closed \
         queue, got {closed_sends}"
    );
}

/// RED (#2759): r1's first record is the SECOND record item of the artifact;
/// its typed refusal must carry the global position 2, not the position 1
/// that a worker-local counter would report.
#[tokio::test]
async fn record_too_large_reports_the_global_artifact_position() {
    let root = tempfile::tempdir().unwrap();
    let repositories = vec!["r0".to_owned(), "r1".to_owned()];
    let home = import_home(root.path(), &repositories).await;
    let artifact = write_ordered(root.path(), &[("r0", 1, 150 * 1024), ("r1", 1, 400 * 1024)]);
    let error = run_inner_for_test(
        &home,
        "app",
        &artifact,
        &CancellationToken::new(),
        200 * 1024,
        None,
        &RunCounters::default(),
    )
    .await
    .err()
    .expect("r1's first record must be refused at the 200 KiB cap");
    match error {
        LogicalImportError::RecordTooLarge { position, .. } => {
            assert_eq!(position, 2, "position must be global over the artifact");
        }
        other => panic!("expected RecordTooLarge, got {other:?}"),
    }
}

/// RED (#2759): the record_load phase line of a failed parallel attempt
/// marks every counter unavailable instead of printing zeros that imply no
/// work happened; a successful attempt still prints the real counters.
#[test]
fn parallel_failure_marks_phase_counters_unavailable() {
    let fields = counter_fields_for_test(None);
    for name in ["records", "commits", "peak_bytes", "peak_unsent_bytes"] {
        assert!(
            fields.contains(&format!("{name}=unavailable")),
            "'{fields}' must mark {name} unavailable"
        );
    }
    assert_eq!(
        counter_fields_for_test(Some((7, 2, 4096, 1024))),
        "records=7 commits=2 peak_bytes=4096 peak_unsent_bytes=1024"
    );
}

async fn import_home(root: &Path, repositories: &[String]) -> ShamirDb {
    let home = ShamirDb::init(SystemStoreConfig::Fjall(root.join("shamir_db_meta.redb")))
        .await
        .unwrap();
    home.create_db("app").await.unwrap();
    for (index, repository) in repositories.iter().enumerate() {
        home.add_repo(
            "app",
            RepoConfig::new(
                repository.clone(),
                BoxRepoFactory::fjall_raw(root.join(format!("repository-{index}"))),
            ),
        )
        .await
        .unwrap();
        home.add_table("app", repository, "rows", false)
            .await
            .unwrap();
    }
    let db = home.get_db("app").unwrap();
    for repository in repositories {
        db.get_table(repository, "rows").await.unwrap();
    }
    home
}

fn dump_header(repositories: &[String], record_count: u64) -> LogicalDumpHeader {
    let counts = SectionKind::ORDERED.map(|section| SectionInventory {
        section,
        expected_items: Some(match section {
            SectionKind::Database => 1,
            SectionKind::Repositories | SectionKind::Tables => repositories.len() as u64,
            SectionKind::Records => record_count,
            _ => 0,
        }),
    });
    LogicalDumpHeader {
        format_version: 1,
        required_features: Vec::new(),
        source_storage_epoch: None,
        application_schema_version: None,
        snapshot_instant: 1,
        repository_versions: repositories
            .iter()
            .map(|repository| RepositoryVersion {
                repository: repository.clone(),
                version: 1,
            })
            .collect(),
        scope: DumpScope {
            repository: None,
            table: None,
            schema_only: false,
            include_artifacts: false,
        },
        encryption: EncryptionMode::None,
        sections: counts.to_vec(),
    }
}

/// Write a records-only artifact; `write_records_section` emits the Records
/// section items.
fn write_dump(
    root: &Path,
    repositories: &[String],
    record_count: u64,
    mut write_records_section: impl FnMut(&mut DumpWriter<File>),
) -> PathBuf {
    let path = root.join("records.mpack");
    let header = dump_header(repositories, record_count);
    let mut writer = DumpWriter::new(File::create(&path).unwrap(), header).unwrap();
    for section in SectionKind::ORDERED {
        writer.start_section(section).unwrap();
        match section {
            SectionKind::Database => writer
                .write_item(&PortableItem::Database(DatabaseItem {
                    name: "app".into(),
                    owner: None,
                    group: None,
                    mode: 0o644,
                    settings: Vec::new(),
                }))
                .unwrap(),
            SectionKind::Repositories => {
                for repository in repositories {
                    writer
                        .write_item(&PortableItem::Repository(RepositoryItem {
                            name: repository.clone(),
                            engine: RepositoryEngine::Fjall,
                            durability: Durability::Default,
                            owner: None,
                            group: None,
                            mode: 0o600,
                        }))
                        .unwrap();
                }
            }
            SectionKind::Tables => {
                for repository in repositories {
                    writer
                        .write_item(&PortableItem::Table(TableItem {
                            repository: repository.clone(),
                            name: "rows".into(),
                            enable_indexes: false,
                            schema_version: 0,
                            schema: LogicalValue::Null,
                            schema_validator: None,
                            buffer_ttl_ms: None,
                            buffer_settings: None,
                            retention: None,
                            owner: None,
                            group: None,
                            mode: 0o600,
                        }))
                        .unwrap();
                }
            }
            SectionKind::Records => write_records_section(&mut writer),
            _ => {}
        }
        writer.end_section().unwrap();
    }
    writer.finish().unwrap();
    path
}

fn write_records(
    root: &Path,
    repositories: &[String],
    records_per_repository: usize,
    value_bytes: usize,
    value: Option<LogicalValue>,
) -> PathBuf {
    let record_count = (repositories.len() * records_per_repository) as u64;
    write_dump(root, repositories, record_count, |writer| {
        for repository in repositories {
            for ordinal in 0..records_per_repository {
                let mut raw_key = vec![0; 16];
                raw_key[8..].copy_from_slice(&(ordinal as u64).to_be_bytes());
                writer
                    .write_item(&PortableItem::Record(RecordItem {
                        repository: repository.clone(),
                        table: "rows".into(),
                        raw_key,
                        value: value
                            .clone()
                            .unwrap_or_else(|| LogicalValue::Bin(vec![ordinal as u8; value_bytes])),
                    }))
                    .unwrap();
            }
        }
    })
}

/// Canonical fixture: for each `(repository, record count, value bytes)`
/// spec, all of that repository's records (ascending keys) before the next
/// repository's — the stream the dump writer accepts (it refuses a
/// descending `(repository, table, key)`).
fn write_ordered(root: &Path, specs: &[(&str, usize, usize)]) -> PathBuf {
    let mut repositories: Vec<String> = Vec::new();
    let mut record_count = 0u64;
    for (repository, count, _) in specs {
        if !repositories.iter().any(|name| name == repository) {
            repositories.push((*repository).to_owned());
        }
        record_count += *count as u64;
    }
    write_dump(root, &repositories, record_count, |writer| {
        for (repository, count, value_bytes) in specs {
            for ordinal in 0..*count {
                let mut raw_key = vec![0; 16];
                raw_key[8..].copy_from_slice(&(ordinal as u64).to_be_bytes());
                writer
                    .write_item(&PortableItem::Record(RecordItem {
                        repository: (*repository).to_owned(),
                        table: "rows".into(),
                        raw_key,
                        value: LogicalValue::Bin(vec![0; *value_bytes]),
                    }))
                    .unwrap();
            }
        }
    })
}
