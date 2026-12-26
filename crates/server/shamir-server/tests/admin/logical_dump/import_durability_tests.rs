//! Durability and batching regression tests for the offline logical import
//! record-load stage on a small streaming fixture (1,200 `bulk/many` records
//! of ~8 KiB plus 2 `bulk/large` 256 KiB blobs — the same deterministic
//! builder as the budget tests, scaled down so this runs in seconds).
//!
//! The load must stage records through per-repo transactions
//! (`begin_tx` → `set_tx` → one `commit_tx` per [`RECORDS_PER_TX` = 512]
//! records or [`RECORD_TX_MAX_BYTES`] staged bytes) instead of one serialized
//! batch commit per record, and the driver's single `flush_all_waiting`
//! before the staged engine drop + reopen + publish rename must remain the
//! durability point. The tail of the file also pins the DEFAULT (parallel)
//! load path: a full multi-repo round trip and the whole-import abort on an
//! injected chunk failure.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use shamir_connect::common::crypto::StoredKey;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::user_record::UserRecord;
use shamir_db::access::{principal64, Actor};
use shamir_db::codecs::interned::common::intern_string_key;
use shamir_db::codecs::interned::query_value_to_inner_with;
use shamir_db::core::interner::Interner;
use shamir_db::engine::db_instance::logical_export::MaintenanceGate;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::table_token_for;
use shamir_db::{ShamirDb, SystemStoreConfig};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_builder::write;
use shamir_query_types::read::{FieldId, ScopeTable};
use shamir_query_types::write::DVal;
use shamir_server::logical_import;
use shamir_server::logical_import::CommitBoundary;
use shamir_server_security::user_directory::FjallUserDirectory;
use shamir_sync::replication_seed::{
    into_query_value, DumpReader, LogicalValue, PortableItem, RecordItem,
};
use shamir_test_diag::FlakeGuard;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_wal::{WalEntryV2, WalEventHeader, WalOpV2};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::logical_dump::fixture;
use crate::logical_dump::fixture::{
    assert_no_stage_leftovers, build_small_fixture, build_streaming_fixture_scaled, export_args,
    export_now, export_on, import_args, import_now, runtime, stage_directory_present,
    system_store_path,
};

/// Canonical complete-entry cap retained for production imports.
const RECORD_TX_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// Fixture build budget (mirrors the budget test's generous bound).
const BUILD_BUDGET: Duration = Duration::from_secs(300);

/// Import allowance: data budget plus the indexed-table rebuild allowance
/// (the byte-bound test's fixture is ~52 MiB, comfortably inside this).
const IMPORT_BUDGET: Duration = Duration::from_secs(240);

/// Bounded read-back of the published target.
const READ_BUDGET: Duration = Duration::from_secs(60);

/// Record counts of the scaled-down streaming fixture (must exceed 2 × 512
/// so at least two per-repo tx commits fire during the load).
const SMALL_RECORDS: usize = 1_200;
const LARGE_RECORDS: usize = 2;

/// Blob-only fixture for the byte-bound flush test (200 × 256 KiB).
const BYTE_TEST_RECORDS: usize = 200;

/// One record of a table, keyed by its exact 16-byte raw key: the
/// publication's logical value must equal the artifact's byte for byte.
type Records = BTreeMap<(String, Vec<u8>), shamir_sync::replication_seed::LogicalValue>;

/// Build the small fixture, export it, and import it into `root/target` on
/// `rt`. Returns the artifact path and the import report; the target is
/// published when this returns. Runs entirely inside `rt`'s context (the
/// caller holds `rt.enter()` for the whole test — `tokio::time::timeout`
/// needs the timer driver installed by `enter`, not just `block_on`).
fn export_and_import(
    root: &std::path::Path,
    rt: &tokio::runtime::Runtime,
    small: usize,
    large: usize,
) -> (std::path::PathBuf, logical_import::ImportReport) {
    let fixture = rt
        .block_on(timeout(
            BUILD_BUDGET,
            build_streaming_fixture_scaled(root, small, large),
        ))
        .unwrap();
    drop(fixture.home);

    let artifact = root.join("dump.mpack");
    export_on(rt, root, &export_args("app", &artifact, false));
    let target = root.join("target");
    let imported = rt
        .block_on(timeout(
            IMPORT_BUDGET,
            logical_import::import(import_args(&artifact, &target), CancellationToken::new()),
        ))
        .unwrap()
        .unwrap();
    assert!(imported.published);
    (artifact, imported)
}

/// Every record of both fixture tables from the freshly opened PUBLISHED
/// target, read through the engine read facade (MaintenanceGate freeze +
/// `capture_logical_export`, exactly what the import's validate stage uses).
/// `tables` lists the (repo, table) pairs to open and read.
fn read_published_records(
    rt: &tokio::runtime::Runtime,
    target: &std::path::Path,
    tables: &[(&str, &str)],
) -> Records {
    rt.block_on(timeout(READ_BUDGET, async {
        let imported = ShamirDb::init(SystemStoreConfig::Fjall(target.join("shamir_db_meta.redb")))
            .await
            .unwrap();
        imported.check_seed_catalogue().await.unwrap();
        // A fresh boot registers table NAMES without initializing their
        // TableManagers; the export reader refuses unopened tables
        // ("table '{name}' must be opened before logical export"). Open
        // every fixture table explicitly, mirroring the validate stage's
        // `open_catalogue_tables`.
        let db = imported.get_db("app").unwrap();
        for (repo, table) in tables {
            db.get_table(repo, table).await.unwrap();
        }
        let owned = imported.clone();
        let gate = MaintenanceGate::default();
        let tables_owned: Vec<(String, String)> = tables
            .iter()
            .map(|(r, t)| (r.to_string(), t.to_string()))
            .collect();
        let records = gate
            .with_freeze(move |guard| {
                Box::pin(async move {
                    let mut records = Records::new();
                    for (repo, table) in &tables_owned {
                        let reader = owned
                            .system_store()
                            .capture_logical_export(&db, guard)
                            .await
                            .unwrap();
                        let mut rows = reader.records(repo, table).await.unwrap();
                        while let Some(page) = rows.next_page().await.unwrap() {
                            for (raw_key, value) in page {
                                let logical =
                                    shamir_sync::replication_seed::from_query_value(&value)
                                        .unwrap();
                                records.insert((table.clone(), raw_key.to_vec()), logical);
                            }
                        }
                    }
                    Ok::<Records, shamir_db::DbError>(records)
                })
                    as std::pin::Pin<
                        Box<
                            dyn std::future::Future<Output = shamir_db::DbResult<Records>>
                                + std::marker::Send
                                + '_,
                        >,
                    >
            })
            .await?;
        drop(imported);
        Ok::<Records, shamir_db::DbError>(records)
    }))
    .unwrap()
    .unwrap()
}

/// Every record of both fixture tables straight from the artifact.
fn read_artifact_records(artifact: &std::path::Path) -> Records {
    let mut records = Records::new();
    let mut reader = DumpReader::new(std::fs::File::open(artifact).unwrap()).unwrap();
    while let Some(item) = reader.next_item().unwrap() {
        let PortableItem::Record(record) = item else {
            continue;
        };
        records.insert((record.table.clone(), record.raw_key.clone()), record.value);
    }
    records
}

/// Full publication equality: after the import completes, a FRESH open of the
/// PUBLISHED directory carries EVERY record of both tables with values
/// byte-identical to the artifact (count + full-value comparison per table).
///
/// This does NOT prove the driver's final `flush_all_waiting` is load-bearing:
/// WAL replay re-materializes committed rows on reopen even without the final
/// data flush (shamir-wal recovery/v2.rs), so a build with that flush removed
/// can still pass here. The flush remains the driver's durability point
/// (driver.rs durability invariant before the drop + reopen + publish).
///
/// Catches (a) a load that drops records while switching to tx-batched
/// commits, and (b) an unopened-table reader refusal on the reopened target
/// (TableManagers uninitialized after a fresh boot), plus the runtime-context
/// bug this file once had (`timeout` evaluated outside any `rt.enter()`).
#[test]
fn published_stage_is_durable_after_import() {
    let rt = runtime();
    let _enter = rt.enter();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let (artifact, _report) = export_and_import(&root, &rt, SMALL_RECORDS, LARGE_RECORDS);
    let target = root.join("target");
    assert!(target.join("shamir_db_meta.redb").exists());

    let published = read_published_records(&rt, &target, &[("bulk", "many"), ("bulk", "large")]);
    let artifact_side = read_artifact_records(&artifact);

    let many = published
        .keys()
        .filter(|(table, _)| table == "many")
        .count();
    let large = published
        .keys()
        .filter(|(table, _)| table == "large")
        .count();
    assert_eq!(many, SMALL_RECORDS, "every bulk/many record published");
    assert_eq!(large, LARGE_RECORDS, "every bulk/large record published");
    // Full-value equality per table: the published logical values equal the
    // artifact's, keyed by the exact exported raw record keys.
    assert_eq!(published, artifact_side, "published records == artifact");
}

/// The load must commit in count-bounded batches, not per record: the import
/// report's `tx_commits` counts the record-load stage's `commit_tx` calls.
/// With 1,202 rows (~8 KiB small rows + two 256 KiB blobs ⇒ ~10 MiB total,
/// far under `RECORD_TX_MAX_BYTES` = 32 MiB, so the count cap governs) and
/// `RECORDS_PER_TX` = 512, the split is exactly 512 + 512 + 178 = 3 commits.
///
/// Catches (a) a revert to per-record `table.set` (zero `commit_tx` calls,
/// fails the lower bound) and (b) a per-record `commit_tx` — commits ==
/// records violates the exact bound — as does any batching constant above
/// 512 records. Also pins the report's `peak_staged_bytes` (count-only
/// batching must never approach the byte cap).
#[test]
fn import_load_commits_in_batches_not_per_record() {
    let rt = runtime();
    let _enter = rt.enter();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let (_artifact, imported) = export_and_import(&root, &rt, SMALL_RECORDS, LARGE_RECORDS);
    // Full-entry encoder admission includes currently interned names such as
    // `id`, `seed`, `pad`, `tag`, and `blob`; the interner persists every
    // 500 rows and resets the pending delta. The fixture remains far below
    // the 32 MiB full-entry cap, so the 512-row count cap governs:
    // 512/512/178 = 3 commits.
    assert_eq!(
        imported.tx_commits, 3,
        "1202 rows at ≤512/tx and ≪32 MiB must split 512+512+178 = 3 commits"
    );
    assert!(
        imported.peak_staged_bytes > 0,
        "the load must stage bytes into transactions"
    );
    assert!(
        imported.peak_staged_bytes <= RECORD_TX_MAX_BYTES,
        "peak staged bytes {} must respect the 32 MiB tx cap",
        imported.peak_staged_bytes
    );
}

/// The load must flush on BYTES, not only on the record count: with 200 ×
/// 256 KiB blobs (`build_streaming_fixture_scaled(root, 0, 200)`; fixture.rs
/// `STREAM_BLOB_BYTES = 256 * 1024` = 262144 B of payload per `bulk/large`
/// row) a count-only policy would stage all 200 rows into ONE tx, but each
/// encoded row body is ≥ 262144 B, so a 32 MiB tx holds ≤
/// 33554432 / 262144 = 128 rows ⇒ ≥ ceil(200/128) = 2 commits; and each
/// encoded body is < 300_000 B (binary payload plus a small envelope), so a
/// tx holds ≥ 33554432 / 300000 ≥ 111 rows ⇒ ≤ ceil(200/111) = 2 commits —
/// the arithmetic pins exactly 2. `peak_staged_bytes` must cross near the
/// cap (a flush decision fires when staged + body + 16 > 32 MiB with body
/// ≥ 262144 B ⇒ peak > 32 MiB − 300_000), which is impossible under a
/// count-only policy at 200 rows.
/// Catches a policy ignoring staged bytes: it would blow the 32 MiB / 64 MiB
/// WAL-frame bound or never report a near-cap peak.
#[test]
fn import_load_flushes_on_bytes_not_only_records() {
    let _guard = FlakeGuard::new("import_load_flushes_on_bytes_not_only_records");
    let rt = runtime();
    let _enter = rt.enter();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let (artifact, imported) = export_and_import(&root, &rt, 0, BYTE_TEST_RECORDS);
    assert_eq!(
        imported.tx_commits, 2,
        "200 × 256 KiB rows at the 32 MiB byte cap must split into exactly 2 commits"
    );
    assert!(
        imported.peak_staged_bytes > RECORD_TX_MAX_BYTES - 300_000,
        "peak {} must cross near the 32 MiB cap (byte-triggered flush)",
        imported.peak_staged_bytes
    );
    assert!(
        imported.peak_staged_bytes <= RECORD_TX_MAX_BYTES,
        "peak staged bytes must never exceed the 32 MiB tx cap"
    );
    // End-to-end correctness of the byte-bound path: every record published.
    let target = root.join("target");
    let published = read_published_records(&rt, &target, &[("bulk", "large")]);
    let artifact_side = read_artifact_records(&artifact);
    assert_eq!(
        published, artifact_side,
        "all {} blob records published byte-identical",
        BYTE_TEST_RECORDS
    );
}

// ---------------------------------------------------------------------------
// Round-3: complete-entry admission (interner delta counted), count-cap
// commits, and the commit-boundary cancellation seam.
// ---------------------------------------------------------------------------

/// Distinct legal field names per custom-fixture row (`bulk/fields`), each
/// exactly [`NAME_BYTES`] UTF-8 bytes (the 256-byte registration cap): 1,600
/// names charge 409,600 map-key bytes per row and 1,602 projection nodes.
/// Projection counts map keys (not string payload) against its 512 KiB
/// budget, leaving 114,684 B for binary data.
const NAMES_PER_ROW: usize = 1_600;
const NAME_BYTES: usize = 256;

/// Shared short field name carrying each row's 600,000-byte string body
/// (total key bytes 409,604; serialized row ≤1,028,300 B, ~20 KiB below the
/// 1 MiB sort-row cap, and over 15 MiB below the 16 MiB frame limit).
const BODY_FIELD: &str = "body";
const BODY_BYTES: usize = 600_000;

/// Ops per Batch (mirrors fixture.rs `STREAM_BATCH_OPS` ≤ the 50-query cap).
const CUSTOM_BATCH_OPS: usize = 25;

/// Absolute deadline for the commit-boundary handshake waits (no sleeps).
const BOUNDARY_DEADLINE: Duration = Duration::from_secs(240);

/// Build a custom fixture (does NOT touch fixture.rs): db `app`, repo
/// `bulk` (fjall_raw), table `fields` (enable_indexes = false), then
/// `rows` inserts, each with [`NAMES_PER_ROW`] distinct 256-byte field names
/// (bool values) plus a 600,000-byte string body under [`BODY_FIELD`], in
/// batches of [`CUSTOM_BATCH_OPS`] ops. Projection charges 409,604 key bytes
/// and 1,602 nodes (within 512 KiB / 2048 nodes). The canonical row is
/// 1,009,604 B of keys and body plus ~17.2 KiB of entry framing, a
/// conservative 1 KiB envelope and the 16-byte sort key: ≤1,028,300 B,
/// ~20 KiB below the 1 MiB sorter row cap; the canonical working charge is
/// ~3.9 MiB, far below the 64 MiB working limit.
async fn build_field_fixture(root: &Path, rows: usize) {
    let owner = create_owner_user(root).await;
    let home = ShamirDb::init(SystemStoreConfig::Fjall(system_store_path(root)))
        .await
        .unwrap();
    home.check_seed_catalogue().await.unwrap();
    home.create_db_as(fixture::DB_NAME, Actor::User(owner))
        .await
        .unwrap();
    home.add_repo_as_with_durability(
        fixture::DB_NAME,
        RepoConfig::new("bulk", BoxRepoFactory::fjall_raw(root.join("data_bulk"))),
        Actor::User(owner),
        None,
    )
    .await
    .unwrap();
    home.add_table_as(
        fixture::DB_NAME,
        "bulk",
        "fields",
        false,
        Actor::User(owner),
    )
    .await
    .unwrap();
    let instance = home.get_db(fixture::DB_NAME).unwrap();
    instance.get_table("bulk", "fields").await.unwrap();
    // Live per-repo dictionary: fence the incarnation, then intern every
    // row's distinct field name through the repo interner (public path,
    // mirroring `logical_dump/fixture.rs::scope_of`).
    let repo_handle = instance.get_repo("bulk").unwrap();
    let permit = repo_handle
        .write_domain()
        .admit()
        .await
        .expect("write admission");
    let fence = repo_handle
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let scope = ScopeTable {
        repo: "bulk".to_string(),
        incarnation: fence.incarnation.to_vec(),
    };
    let mgr = repo_handle.repo_interner().await.unwrap();
    let interner = mgr.get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    let body = "y".repeat(BODY_BYTES);
    let body_key = interner
        .touch_ind(BODY_FIELD)
        .unwrap_or_else(|e| panic!("interner touch {BODY_FIELD:?}: {e}"))
        .into_key();
    let body_id = FieldId::new(body_key.id()).expect("interner issued a zero id");
    dict.touch(BODY_FIELD, body_id)
        .expect("dictionary touch failed");
    for start in (0..rows).step_by(CUSTOM_BATCH_OPS) {
        let mut batch = Batch::new();
        batch.scopes([scope.clone()]);
        for i in start..(start + CUSTOM_BATCH_OPS).min(rows) {
            let mut row = new_map();
            for slot in 0..NAMES_PER_ROW {
                // Legal 256-byte ASCII name, distinct per (row, slot).
                let name = format!("f{i:04}_{slot:05}_{}", "n".repeat(NAME_BYTES - 12));
                assert_eq!(name.len(), NAME_BYTES);
                let key = interner
                    .touch_ind(&name)
                    .unwrap_or_else(|e| panic!("interner touch {name:?}: {e}"))
                    .into_key();
                let id = FieldId::new(key.id()).expect("interner issued a zero id");
                dict.touch(&name, id).expect("dictionary touch failed");
                row.insert(id, DVal::Bool(true));
            }
            row.insert(body_id, DVal::String(body.clone()));
            batch.op(
                format!("put_field_{i:06}"),
                write::Insert::with_repo("bulk", "fields")
                    .row_dval(DVal::Map(row))
                    .build(&dict)
                    .expect("row lowers"),
            );
        }
        home.execute(fixture::DB_NAME, &batch.build())
            .await
            .unwrap();
        home.flush_all_waiting().await.unwrap();
    }
}

/// Smallest mirror of fixture.rs's private `create_owner_user`: one
/// enabled user "owner" in a `users/` directory; returns the principal64
/// catalogue id (the fixture helper is private to its module, so it is
/// mirrored here rather than widened).
async fn create_owner_user(root: &Path) -> u64 {
    let directory = FjallUserDirectory::open(root.join(fixture::USER_DIRECTORY_DIR)).unwrap();
    let user_record = UserRecord {
        salt: [7; 16],
        stored_key: StoredKey([8; 32]),
        server_key: Zeroizing::new([9; 32]),
        kdf_params: KdfParams::DEFAULT,
        tickets_invalid_before_ns: 0,
    };
    let user_id = directory
        .insert_with_scope("owner".to_string(), user_record, None)
        .unwrap();
    principal64(user_id)
}

/// Build the given fixture shape, export it, and return the artifact path
/// (the builder engine is dropped before the export, as everywhere else).
fn build_and_export(
    root: &std::path::Path,
    rt: &tokio::runtime::Runtime,
    small: usize,
    large: usize,
) -> std::path::PathBuf {
    let fixture = rt
        .block_on(timeout(
            BUILD_BUDGET,
            fixture::build_streaming_fixture_scaled(root, small, large),
        ))
        .unwrap();
    drop(fixture.home);
    let artifact = root.join("dump.mpack");
    fixture::export_on(rt, root, &fixture::export_args("app", &artifact, false));
    artifact
}

fn field_import_rows(artifact: &Path) -> Vec<RecordItem> {
    let mut rows = Vec::new();
    let mut reader = DumpReader::new(std::fs::File::open(artifact).unwrap()).unwrap();
    while let Some(item) = reader.next_item().unwrap() {
        if let PortableItem::Record(record) = item {
            rows.push(record);
        }
    }
    rows
}

/// Simulate the production admission order from artifact values: intern each
/// row before checking the delta trigger, measure actual encoded `InnerValue`
/// bodies, and size each candidate complete WAL entry with the WAL encoder.
/// The returned positions are the incoming row positions at each commit (the
/// final entry is the tail commit); `trigger_position` records the first row
/// whose accumulated delta crosses the encoded 8 MiB persistence threshold.
struct CommitSimulation {
    positions: Vec<u64>,
    trigger_position: Option<u64>,
}

fn expected_commit_positions(records: &[RecordItem]) -> CommitSimulation {
    let interner = Interner::new();
    let persisted_high_water = std::cell::Cell::new(0_u64);
    let mut delta = BTreeMap::<u64, String>::new();
    let mut puts = Vec::<WalOpV2>::new();
    let mut positions = Vec::new();
    let mut trigger_position = None;
    let mut last_id = 0_u64;
    for (index, record) in records.iter().enumerate() {
        let value = into_query_value(record.value.clone()).unwrap();
        let row_names = std::cell::RefCell::new(BTreeMap::<u64, String>::new());
        let inner = query_value_to_inner_with(&value, &|name| {
            let id = intern_string_key(&interner, name)?;
            if id.id() > persisted_high_water.get() {
                row_names
                    .borrow_mut()
                    .entry(id.id())
                    .or_insert_with(|| name.to_owned());
            }
            Ok(id)
        })
        .unwrap();
        let body = inner.to_bytes().unwrap();
        let raw_key: [u8; 16] = record.raw_key.clone().try_into().unwrap();
        let put = WalOpV2::Put {
            table_id_interned: 0,
            rid: RecordId(raw_key),
            body,
        };
        let candidate_names = row_names.into_inner();
        let mut candidate_delta = delta.clone();
        candidate_delta.extend(candidate_names.iter().map(|(id, name)| (*id, name.clone())));
        let trigger_persisted =
            encoded_delta_len(&record.repository, &record.table, &candidate_delta)
                > RECORD_TX_MAX_BYTES / 4;
        let position = index as u64 + 1;
        if trigger_persisted && trigger_position.is_none() {
            trigger_position = Some(position);
        }
        let (admission_delta, row_delta) = if trigger_persisted {
            persisted_high_water.set(interner.max_published_id());
            (BTreeMap::new(), BTreeMap::new())
        } else {
            (candidate_delta.clone(), candidate_names)
        };
        let mut candidate_puts = puts.clone();
        candidate_puts.push(put.clone());
        if !puts.is_empty()
            && (puts.len() >= 512
                || complete_entry_len(
                    &record.repository,
                    &record.table,
                    &candidate_puts,
                    &admission_delta,
                ) > RECORD_TX_MAX_BYTES)
        {
            positions.push(position);
            puts = vec![put];
            delta = if trigger_persisted {
                BTreeMap::new()
            } else {
                row_delta
            };
        } else {
            puts = candidate_puts;
            delta = admission_delta;
        }
        last_id = position;
    }
    if !puts.is_empty() {
        positions.push(last_id);
    }
    CommitSimulation {
        positions,
        trigger_position,
    }
}

fn exact_single_record_bound(record: &RecordItem) -> u64 {
    let interner = Interner::new();
    let value = into_query_value(record.value.clone()).unwrap();
    let inner =
        query_value_to_inner_with(&value, &|name| intern_string_key(&interner, name)).unwrap();
    let raw_key: [u8; 16] = record.raw_key.clone().try_into().unwrap();
    // Postcard encodes the table token as a varint: the real hash token is
    // wider than the placeholder 0, so the exact bound needs the real one.
    let token = table_token_for(&record.table);
    let put = WalOpV2::Put {
        table_id_interned: token,
        rid: RecordId(raw_key),
        body: inner.to_bytes().unwrap(),
    };
    let counter_delta = WalOpV2::CounterDelta {
        table_id_interned: token,
        delta: 1,
    };
    make_simulation_entry_for(
        token,
        &record.repository,
        &record.table,
        vec![put, counter_delta],
        &BTreeMap::new(),
    )
    .encoded_len()
    .unwrap() as u64
}

fn encoded_delta_len(repo: &str, table: &str, delta: &BTreeMap<u64, String>) -> u64 {
    let with_delta = make_simulation_entry(repo, table, vec![], delta)
        .encoded_len()
        .unwrap();
    let without_delta = make_simulation_entry(repo, table, vec![], &BTreeMap::new())
        .encoded_len()
        .unwrap();
    (with_delta - without_delta) as u64
}

fn complete_entry_len(
    repo: &str,
    table: &str,
    puts: &[WalOpV2],
    delta: &BTreeMap<u64, String>,
) -> u64 {
    make_simulation_entry(repo, table, puts.to_vec(), delta)
        .encoded_len()
        .unwrap() as u64
}

fn make_simulation_entry(
    repo: &str,
    table: &str,
    puts: Vec<WalOpV2>,
    delta: &BTreeMap<u64, String>,
) -> WalEntryV2 {
    make_simulation_entry_for(0, repo, table, puts, delta)
}

fn make_simulation_entry_for(
    token: u64,
    repo: &str,
    table: &str,
    mut puts: Vec<WalOpV2>,
    delta: &BTreeMap<u64, String>,
) -> WalEntryV2 {
    if !puts.iter().any(|op| {
        matches!(
            op,
            WalOpV2::CounterDelta { table_id_interned, .. } if *table_id_interned == token
        )
    }) {
        let counter_delta = puts.len() as i64;
        puts.push(WalOpV2::CounterDelta {
            table_id_interned: token,
            delta: counter_delta,
        });
    }
    WalEntryV2 {
        txn_id: 0,
        repo_id_interned: 0,
        started_at_ns: 0,
        commit_version: 0,
        ops: fixture::with_incarnation(puts, token),
        interner_delta: delta
            .iter()
            .map(|(id, name)| (0, name.clone(), *id))
            .collect(),
        event: Some(WalEventHeader {
            repo: repo.to_owned(),
            actor: Actor::System,
            tx_id: 0,
            timestamp_ns: 0,
            table_names: vec![(token, table.to_owned())],
            extra_changes: vec![],
        }),
    }
}

/// Each row contributes 1,600 legal 256-byte names, so the encoded delta
/// crosses the 8 MiB persistence trigger every ~19 rows; the simulator runs
/// that same persistence ordering over every row via the WAL encoder. The
/// encoder-measured commit positions are derived from the artifact, not
/// hard-coded: the assertions require a trigger, at least two commits, a
/// tail at row 60, and observed boundary submissions equal to the simulated
/// positions. Projection charges 409,604 map-key bytes (not string payload)
/// and 1,602 nodes, inside the 512 KiB / 2048-node budget; the serialized
/// row is ≤1,028,300 B (~20 KiB below the 1 MiB sorter cap) and its working
/// charge is ~3.9 MiB, far below the 64 MiB limit.
#[test]
fn import_load_splits_large_interner_delta() {
    let rt = runtime();
    let _enter = rt.enter();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    rt.block_on(timeout(BUILD_BUDGET, build_field_fixture(&root, 60)))
        .unwrap();
    let artifact = root.join("dump.mpack");
    fixture::export_on(&rt, &root, &fixture::export_args("app", &artifact, false));
    let target = root.join("target");
    let records = field_import_rows(&artifact);
    let simulation = expected_commit_positions(&records);
    assert_eq!(records.len(), 60, "every custom-fixture row exported");
    assert!(
        simulation.trigger_position.is_some(),
        "the interner-delta persistence trigger must fire"
    );
    assert!(
        simulation.positions.len() >= 2,
        "the import must split across at least two byte-cap commits: {:?}",
        simulation.positions
    );
    assert_eq!(
        simulation.positions.last().copied(),
        Some(60),
        "the simulated commits must end at the row-60 tail"
    );
    let boundary = CommitBoundary::armed();
    let reached = boundary.at_boundary.clone();
    let resume = boundary.resume.clone();
    let positions = boundary.submission_positions.clone();
    let handle = rt.spawn(logical_import::import_with_boundary(
        fixture::import_args(&artifact, &target),
        CancellationToken::new(),
        boundary,
    ));
    // Every simulated commit — each mid-stream commit and the row-60 tail —
    // waits once at the attempt-local commit boundary.
    for _ in 0..simulation.positions.len() {
        rt.block_on(timeout(BOUNDARY_DEADLINE, reached.notified()))
            .unwrap();
        resume.notify_one();
    }
    let imported = rt
        .block_on(timeout(IMPORT_BUDGET, async { handle.await.unwrap() }))
        .unwrap()
        .unwrap();
    assert_eq!(imported.tx_commits, simulation.positions.len() as u64);
    assert_eq!(*positions.lock().unwrap(), simulation.positions);
    assert!(imported.peak_staged_bytes <= RECORD_TX_MAX_BYTES);
    let published = read_published_records(&rt, &target, &[("bulk", "fields")]);
    let artifact_side = read_artifact_records(&artifact);
    assert_eq!(
        published, artifact_side,
        "all 60 exportable custom-fixture rows published byte-identical"
    );
}

/// Refusal through the real import pipeline: the tiny attempt-local cap is
/// applied only after the interner trigger/persist path has run. The ordinary
/// `build_and_export(..., 1, 0)` streaming fixture has short map keys, an
/// 8,192-byte string, and a 256-byte binary value (plus key bytes), all well
/// below projection.rs's 512 KiB key/binary expansion budget; it does not use
/// the custom fixture's giant names or bodies.
#[test]
fn import_refuses_a_row_with_exact_typed_bound_before_any_submission() {
    let rt = runtime();
    let _enter = rt.enter();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let artifact = build_and_export(&root, &rt, 1, 0);
    let record = field_import_rows(&artifact).remove(0);
    let expected_bound = exact_single_record_bound(&record);
    let target = root.join("target");
    let boundary = CommitBoundary::armed_with_test_cap(1);
    let submissions = boundary.submissions.clone();
    let outcome = rt
        .block_on(timeout(
            IMPORT_BUDGET,
            logical_import::import_with_boundary(
                fixture::import_args(&artifact, &target),
                CancellationToken::new(),
                boundary,
            ),
        ))
        .unwrap();
    match outcome {
        Err(logical_import::LogicalImportError::RecordTooLarge {
            position,
            bound_bytes,
            cap_bytes,
        }) => {
            assert_eq!(position, 1);
            assert_eq!(bound_bytes, expected_bound);
            assert_eq!(cap_bytes, 1);
        }
        other => panic!("expected exact RecordTooLarge refusal, got {other:?}"),
    }
    assert_eq!(submissions.load(Ordering::SeqCst), 0);
    assert!(!target.join("shamir_db_meta.redb").exists());
}

/// The load must commit exactly once at the count cap: 512 rows from
/// `build_streaming_fixture_scaled(root, 512, 0)`. The complete-entry charges
/// are encoder-measured and remain below 32 MiB; the delta resets at row 500,
/// so the count cap governs and only the tail commit fires: 1 commit.
///
/// Catches a meter that commits early (e.g. per-record or on the delta
/// term): any extra commit breaks the exact bound.
#[test]
fn import_load_commits_once_at_the_count_cap() {
    let rt = runtime();
    let _enter = rt.enter();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let (_artifact, imported) = export_and_import(&root, &rt, 512, 0);
    assert_eq!(
        imported.tx_commits, 1,
        "512 rows ⇒ no mid-stream commit, tail only"
    );
}

/// One row past the count cap must produce exactly one mid-stream commit
/// plus the tail: 513 rows — row 513's admission sees pending = 512 ≥
/// `RECORDS_PER_TX`, then stages in the fresh batch and tail-commits: 2.
///
/// Catches a meter that drops the count cap or mis-accounts the tail.
#[test]
fn import_load_commits_twice_past_the_count_cap() {
    let rt = runtime();
    let _enter = rt.enter();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let (_artifact, imported) = export_and_import(&root, &rt, 513, 0);
    assert_eq!(
        imported.tx_commits, 2,
        "513 rows ⇒ CommitFirst at row 513 (pending == 512) + tail = 2 commits"
    );
}

/// Cancellation at an armed commit boundary must issue NO commit: the load
/// waits at the boundary (first one = the row-513 mid-stream commit of the
/// 1,202-row fixture), the test observes it, cancels, releases — and the
/// import must return `Cancelled` with `commits == 0`.
///
/// Catches a load that commits AFTER cancellation (a dropped/detached
/// commit can leave a stage behind; the driver's error path discards it
/// and a later retry cleans any stale stage — that cleanup is what makes
/// zero-commits-safe acceptable).
#[test]
fn import_cancelled_before_a_mid_stream_commit_issues_no_commit() {
    let rt = runtime();
    let _enter = rt.enter();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let artifact = build_and_export(&root, &rt, SMALL_RECORDS, LARGE_RECORDS);
    let target = root.join("target");
    let token = CancellationToken::new();
    let boundary = CommitBoundary::armed();
    let reached = boundary.at_boundary.clone();
    let resume = boundary.resume.clone();
    let submissions = boundary.submissions.clone();
    let handle = rt.spawn(logical_import::import_with_boundary(
        fixture::import_args(&artifact, &target),
        token.clone(),
        boundary,
    ));
    rt.block_on(timeout(BOUNDARY_DEADLINE, reached.notified()))
        .unwrap();
    assert_eq!(submissions.load(Ordering::SeqCst), 0);
    token.cancel();
    resume.notify_one();
    let outcome = rt
        .block_on(timeout(BOUNDARY_DEADLINE, async { handle.await.unwrap() }))
        .unwrap();
    assert!(
        matches!(outcome, Err(logical_import::LogicalImportError::Cancelled)),
        "cancelled import must return Cancelled, got {outcome:?}"
    );
    assert_eq!(submissions.load(Ordering::SeqCst), 0);
    assert!(
        !target.join("shamir_db_meta.redb").exists(),
        "the target must never be published by a cancelled import"
    );
}

/// Same handshake at the TAIL commit: the (300, 0) fixture is below the
/// 512-record count cap; cancellation there must issue no commit.
#[test]
fn import_cancelled_before_the_tail_commit_issues_no_commit() {
    let rt = runtime();
    let _enter = rt.enter();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let artifact = build_and_export(&root, &rt, 300, 0);
    let target = root.join("target");
    let token = CancellationToken::new();
    let boundary = CommitBoundary::armed();
    let reached = boundary.at_boundary.clone();
    let resume = boundary.resume.clone();
    let submissions = boundary.submissions.clone();
    let handle = rt.spawn(logical_import::import_with_boundary(
        fixture::import_args(&artifact, &target),
        token.clone(),
        boundary,
    ));
    rt.block_on(timeout(BOUNDARY_DEADLINE, reached.notified()))
        .unwrap();
    assert_eq!(submissions.load(Ordering::SeqCst), 0);
    token.cancel();
    resume.notify_one();
    let outcome = rt
        .block_on(timeout(BOUNDARY_DEADLINE, async { handle.await.unwrap() }))
        .unwrap();
    assert!(
        matches!(outcome, Err(logical_import::LogicalImportError::Cancelled)),
        "cancelled import must return Cancelled, got {outcome:?}"
    );
    assert_eq!(submissions.load(Ordering::SeqCst), 0);
    assert!(
        !target.join("shamir_db_meta.redb").exists(),
        "the target must never be published by a cancelled import"
    );
}

type ParallelRecords = Vec<(String, String, Vec<u8>, LogicalValue)>;

fn read_parallel_records(path: &Path) -> ParallelRecords {
    let mut reader = DumpReader::new(File::open(path).unwrap()).unwrap();
    let mut records = Vec::new();
    while let Some(item) = reader.next_item().unwrap() {
        if let PortableItem::Record(record) = item {
            records.push((
                record.repository,
                record.table,
                record.raw_key,
                record.value,
            ));
        }
    }
    records
}

/// The default load path is the parallel one (no test commit boundary): the
/// small multi-repository fixture must round trip so every repository's
/// worker stage produces exactly the artifact's records — proven by
/// re-exporting the published target and comparing the record frames.
#[test]
fn parallel_import_round_trips_every_record_of_every_repository() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let fixture = runtime().block_on(build_small_fixture(&root));
    drop(fixture.home);

    let artifact = root.join("source.mpack");
    export_now(&root, &export_args("app", &artifact, false));
    let target = root.join("target");
    let report = import_now(&import_args(&artifact, &target), CancellationToken::new()).unwrap();
    assert!(report.published);
    assert!(report.items > 0);

    let reexport = root.join("target-export.mpack");
    export_now(&target, &export_args("app", &reexport, false));
    let mut source = read_parallel_records(&artifact);
    let mut imported = read_parallel_records(&reexport);
    source.sort();
    imported.sort();
    assert_eq!(source, imported);
    assert!(
        !root.join("target.import.lock").exists(),
        "the import lock file must be removed after a published import"
    );
    assert!(
        !stage_directory_present(&root),
        "a stage directory was left behind"
    );
}

/// Without the whole-import cancellation a failing chunk worker would leave
/// the other repositories' committed data published (or a stage behind). The
/// injected failure in one repository's chunk load must abort the whole
/// import: typed load error, no published target, no stage, no lock file
/// left behind.
#[test]
fn injected_chunk_failure_aborts_the_parallel_import_with_no_leftovers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let fixture = runtime().block_on(build_small_fixture(&root));
    drop(fixture.home);

    let artifact = root.join("source.mpack");
    export_now(&root, &export_args("app", &artifact, false));
    let target = root.join("target");
    let error = runtime()
        .block_on(logical_import::import_with_parallel_fault(
            import_args(&artifact, &target),
            CancellationToken::new(),
            "cold".to_string(),
        ))
        .unwrap_err();
    assert!(
        matches!(error, logical_import::LogicalImportError::Load(_)),
        "expected a typed load failure, got {error:#}"
    );
    assert_no_stage_leftovers(&root, &target);
}
