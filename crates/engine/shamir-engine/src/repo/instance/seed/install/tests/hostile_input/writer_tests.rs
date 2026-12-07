use super::super::helpers::inventory;
use super::super::helpers::payload;
use super::super::helpers::receipt;
use super::super::helpers::repo;
use super::harness::{harness_async, store, INVENTORY_KEY, ROW_CAP, TABLE_COUNT_CAP};
use super::metadata_tests::metadata_inputs;
use crate::meta::MetaEnvelope;
use crate::repo::SeedImageWriter;
use crate::repo::SeedInstallState;
use crate::repo::SeedTable;
use bytes::Bytes;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_storage::types::RecordKey;
use shamir_types::types::record_id::RecordId;
use std::sync::Arc;

#[tokio::test]
async fn local_id_mapping_refuses_cuts_and_mismatches() {
    let store = store().await;
    let valid = MetaEnvelope::new(inventory()).encode().unwrap();
    store
        .set(RecordKey::from_slice(INVENTORY_KEY), Bytes::from(valid))
        .await
        .unwrap();
    let ids = MetaEnvelope::new(vec![(
        "items".to_owned(),
        shamir_types::types::record_id::RecordId::new(),
    )])
    .encode()
    .unwrap();
    let expected_tables = inventory();
    let cases = metadata_inputs(&ids, 30, 0x2132_0004);
    for (name, input) in &cases {
        let owned = Bytes::from(input.to_vec());
        let store = store.clone();
        let strict = name.starts_with("prefix-");
        let expected_tables = expected_tables.clone();
        harness_async(name, input, async move {
            let _ = store
                .set(
                    RecordKey::from_slice(b"__meta__/seed_install/local_table_ids"),
                    owned,
                )
                .await;
            let loaded = SeedTable::load_configs(&store).await;
            if strict {
                assert!(
                    matches!(loaded, Err(DbError::Codec(_))),
                    "{name}: hostile local-id prefix must be a typed Codec refusal: {loaded:?}",
                );
                return;
            }
            // On Ok: exactly the two inventory tables configured in inventory
            // order with Some store IDs; re-encoding the (name, RecordId) pairs
            // must reproduce the input bytes exactly.
            match loaded {
                Err(DbError::Codec(_)) => {}
                Err(error) => {
                    panic!("{name}: only typed Codec refusals are accepted, got {error:?}")
                }
                Ok(configs) => {
                    assert_eq!(
                        configs.len(),
                        expected_tables.len(),
                        "{name}: Ok mapping must configure every inventory table",
                    );
                    let ids: Vec<(String, RecordId)> = configs
                        .iter()
                        .zip(&expected_tables)
                        .map(|(config, table)| {
                            assert_eq!(
                                config.name, table.name,
                                "{name}: configured table must match inventory order/name",
                            );
                            let id = config
                                .store_id
                                .unwrap_or_else(|| panic!("{name}: store ID must be Some"));
                            (config.name.clone(), id)
                        })
                        .collect();
                    let reencoded = MetaEnvelope::new(ids)
                        .encode()
                        .unwrap_or_else(|e| panic!("{name}: mapping re-encode failed: {e}"));
                    assert_eq!(
                        &reencoded, input,
                        "{name}: re-encoded (name, RecordId) pairs must equal the input bytes",
                    );
                }
            }
        })
        .await;
    }
}

#[tokio::test]
async fn writer_refuses_hostile_table_names_and_leaves_state_clean() {
    let hostile_names = ["", "..", "../evil", "a/b", "a\\b", "__meta__"];
    for name in hostile_names {
        let image = repo(Arc::new(InMemoryRepo::new()), Vec::new());
        let info = image.tx_info_store().await.unwrap();
        let tables = vec![SeedTable {
            name: name.to_owned(),
            live_records: 0,
        }];
        let label = format!("table-name-{name}");
        let label_ref = &label;
        let tables_ref = &tables;
        harness_async(&label, name.as_bytes(), async {
            let outcome =
                SeedImageWriter::begin(image.clone(), receipt(), tables_ref.clone()).await;
            // `begin` promises `DbError::Codec` for inventory-name refusals
            // (writer.rs:69–75). The path-separator/.. names stay in the
            // same strict oracle: this assertion is EXPECTED RED against the
            // current production code — do not weaken it here and do not
            // change writer.rs to make it pass.
            // `SeedImageWriter` itself is not `Debug`, so format only the
            // error side of the outcome.
            let refused = matches!(outcome, Err(DbError::Codec(_)));
            assert!(
                refused,
                "{label_ref}: hostile table name must be a typed Codec refusal, got {:?}",
                outcome.err(),
            );
        })
        .await;
        // A refused begin leaves NO partially installed repository visible.
        assert_eq!(SeedInstallState::load(&info).await.unwrap(), None);
        assert_eq!(image.table_count(), 0);
    }
}

#[tokio::test]
async fn writer_refuses_hostile_rows_and_never_completes() {
    let oversized_key = Bytes::from(vec![b'k'; ROW_CAP / 2 + 1]);
    let oversized_payload = Bytes::from(vec![b'p'; ROW_CAP / 2 + 1]);
    struct RowCase {
        label: &'static str,
        table: usize,
        key: Bytes,
        value: Bytes,
    }
    let good = payload();
    let row_cases = [
        RowCase {
            label: "row-ordinal-out-of-range",
            table: 7,
            key: Bytes::from_static(b"key"),
            value: good.clone(),
        },
        RowCase {
            label: "row-over-size-budget",
            table: 0,
            key: oversized_key.clone(),
            value: oversized_payload.clone(),
        },
        RowCase {
            label: "row-not-a-map",
            table: 0,
            key: Bytes::from_static(b"key"),
            value: Bytes::from(vec![0xc2]),
        },
        RowCase {
            label: "row-trailing-bytes",
            table: 0,
            key: Bytes::from_static(b"key"),
            value: {
                let mut bytes = good.to_vec();
                bytes.push(0x00);
                Bytes::from(bytes)
            },
        },
    ];
    for case in row_cases {
        let image = repo(Arc::new(InMemoryRepo::new()), Vec::new());
        let info = image.tx_info_store().await.unwrap();
        let mut writer = SeedImageWriter::begin(image, receipt(), inventory())
            .await
            .unwrap();
        writer.binding(700, "outer").await.unwrap();
        writer.binding(900, "inner").await.unwrap();
        let key = case.key.clone();
        let value = case.value.clone();
        let label = case.label.to_owned();
        let hint = value.to_vec();
        let label_ref = &label;
        harness_async(&label, &hint, async move {
            let row = writer.row(case.table, key, value).await;
            assert!(
                matches!(row, Err(DbError::Codec(_))),
                "{label_ref}: hostile row must be a typed Codec refusal: {row:?}",
            );
            // `row()` poisoned the attempt, so `finish()` refuses with the
            // typed fresh-staging storage error, not Codec (writer.rs).
            let finished = writer.finish(&[]).await;
            assert!(
                matches!(&finished, Err(DbError::Storage(message)) if message.contains("fresh staging")),
                "{label_ref}: poisoned attempt must refuse finish with fresh-staging storage error: {finished:?}",
            );
        })
        .await;
        // Refusal leaves an Installing (unservable) image, never Complete.
        assert!(matches!(
            SeedInstallState::load(&info).await.unwrap(),
            Some(SeedInstallState::Installing(_)),
        ));
        assert!(SeedInstallState::require_complete(&info, true)
            .await
            .is_err());
    }

    // Inventory declaring more rows/tables than the stream delivers.
    for extra in [1, TABLE_COUNT_CAP as u64] {
        let image = repo(Arc::new(InMemoryRepo::new()), Vec::new());
        let mut tables = inventory();
        tables[0].live_records = 1 + extra;
        let mut writer = SeedImageWriter::begin(image, receipt(), tables)
            .await
            .unwrap();
        writer.binding(700, "outer").await.unwrap();
        writer.binding(900, "inner").await.unwrap();
        harness_async("inventory-over-declared-rows", &good, async {
            let row = writer
                .row(0, Bytes::from_static(b"key"), good.clone())
                .await;
            assert!(row.is_ok(), "the declared row itself must be admitted");
            let finished = writer.finish(&[]).await;
            assert!(
                matches!(finished, Err(DbError::Codec(_))),
                "inventory declaring extra rows must refuse completion: {finished:?}",
            );
        })
        .await;
    }
    // Declared live_records of u64::MAX still only admits bounded rows and
    // refuses completion (no allocation driven by the declared count).
    let image = repo(Arc::new(InMemoryRepo::new()), Vec::new());
    let tables = vec![SeedTable {
        name: "items".into(),
        live_records: u64::MAX,
    }];
    let mut writer = SeedImageWriter::begin(image, receipt(), tables)
        .await
        .unwrap();
    writer.binding(700, "outer").await.unwrap();
    writer.binding(900, "inner").await.unwrap();
    harness_async("declared-count-u64-max", &good, async {
        let row = writer
            .row(0, Bytes::from_static(b"key"), good.clone())
            .await;
        assert!(row.is_ok(), "a bounded row must still be admitted");
        let finished = writer.finish(&[]).await;
        assert!(
            matches!(finished, Err(DbError::Codec(_))),
            "u64::MAX declared count must refuse completion: {finished:?}",
        );
    })
    .await;

    // Keys out of strictly increasing order and duplicates are refused. The
    // first refusal poisons the attempt, so each case gets a fresh writer.
    for (case, second) in [
        ("keys-out-of-order", b"a".as_slice()),
        ("keys-duplicate", b"b".as_slice()),
    ] {
        let image = repo(Arc::new(InMemoryRepo::new()), Vec::new());
        let mut writer = SeedImageWriter::begin(image, receipt(), inventory())
            .await
            .unwrap();
        writer.binding(700, "outer").await.unwrap();
        writer.binding(900, "inner").await.unwrap();
        harness_async(case, &good, async {
            let first = writer.row(0, Bytes::from_static(b"b"), good.clone()).await;
            assert!(
                first.is_ok(),
                "the first in-order key must be admitted: {first:?}",
            );
            let refused = writer.row(0, Bytes::copy_from_slice(second), good.clone()).await;
            assert!(
                matches!(refused, Err(DbError::Codec(_))),
                "{case}: must be a typed Codec refusal: {refused:?}",
            );
            // The refusal poisoned the attempt, so `finish()` returns the
            // typed fresh-staging storage error.
            let finished = writer.finish(&[]).await;
            assert!(
                matches!(&finished, Err(DbError::Storage(message)) if message.contains("fresh staging")),
                "poisoned attempt must refuse finish with fresh-staging storage error: {finished:?}",
            );
        })
        .await;
    }
}
