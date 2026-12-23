//! Parallel record-load unit tests: the load-phase order/duplicate refusal
//! that spans chunk boundaries (task #2201).

use std::fs::File;
use std::path::{Path, PathBuf};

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
    logical_value_bytes_for_test, max_unsent_bytes_for_test, record_item_bytes_for_test,
    run_inner_for_test,
};
use super::super::record::check_record_order;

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

    let loaded = run_inner_for_test(
        &home,
        "app",
        &artifact,
        &CancellationToken::new(),
        32 * 1024 * 1024,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        loaded.records,
        (REPOSITORIES * RECORDS_PER_REPOSITORY) as u64,
        "all small repository records loaded"
    );
    let largest_record = RecordItem {
        repository: repositories[0].clone(),
        table: "rows".into(),
        raw_key: vec![0; 16],
        value: LogicalValue::Bin(vec![0; VALUE_BYTES]),
    };
    let largest_record_charge = record_item_bytes_for_test(&largest_record) as u64;
    assert!(
        loaded.peak_unsent_bytes <= max_unsent_bytes_for_test() as u64 + largest_record_charge,
        "unsent peak {} exceeds budget plus largest record {}",
        loaded.peak_unsent_bytes,
        largest_record_charge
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
    let large_loaded = run_inner_for_test(
        &large_home,
        "app",
        &large_path,
        &CancellationToken::new(),
        32 * 1024 * 1024,
        None,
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
    )
    .await
    .err()
    .expect("the worker's RecordTooLarge failure must surface");
    assert!(
        matches!(error, LogicalImportError::RecordTooLarge { .. }),
        "worker's typed failure must win over queue state, got {error:?}"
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

fn write_records(
    root: &Path,
    repositories: &[String],
    records_per_repository: usize,
    value_bytes: usize,
    value: Option<LogicalValue>,
) -> PathBuf {
    let path = root.join("records.mpack");
    let counts = SectionKind::ORDERED.map(|section| SectionInventory {
        section,
        expected_items: Some(match section {
            SectionKind::Database => 1,
            SectionKind::Repositories | SectionKind::Tables => repositories.len() as u64,
            SectionKind::Records => (repositories.len() * records_per_repository) as u64,
            _ => 0,
        }),
    });
    let header = LogicalDumpHeader {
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
    };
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
            SectionKind::Records => {
                for repository in repositories {
                    for ordinal in 0..records_per_repository {
                        let mut raw_key = vec![0; 16];
                        raw_key[8..].copy_from_slice(&(ordinal as u64).to_be_bytes());
                        writer
                            .write_item(&PortableItem::Record(RecordItem {
                                repository: repository.clone(),
                                table: "rows".into(),
                                raw_key,
                                value: value.clone().unwrap_or_else(|| {
                                    LogicalValue::Bin(vec![ordinal as u8; value_bytes])
                                }),
                            }))
                            .unwrap();
                    }
                }
            }
            _ => {}
        }
        writer.end_section().unwrap();
    }
    writer.finish().unwrap();
    path
}
