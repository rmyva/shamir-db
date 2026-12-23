use std::sync::Arc;

use shamir_engine::meta::repo_identity::RepoIdentity;
use shamir_engine::repo::{BoxRepo, RepoInstance, SeedImageWriter, SeedReceipt, SeedTable};
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_storage::types::RecordKey;
use shamir_types::types::value::QueryValue;

use crate::shamir_db::shamir_db::schema_management::parse_schema;
use crate::ShamirDb;

use super::super::records_codec::decode_schema_records;

#[tokio::test]
async fn names_schema_is_compiled_and_durable_before_complete() {
    let home = ShamirDb::init_memory().await.unwrap();
    let image = RepoInstance::new(
        "main".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        Vec::new(),
    );
    let receipt = SeedReceipt {
        artifact_digest: "a".repeat(64),
        source_db: "app".into(),
        source_repo: "main".into(),
        source_identity: RepoIdentity {
            lineage_id: [8; 16],
            history_epoch: 1,
        },
        schema_digest: "b".repeat(64),
        source_version: 73,
        local_baseline: 1,
    };
    let mut writer = SeedImageWriter::begin(
        image.clone(),
        receipt,
        vec![SeedTable {
            name: "items".into(),
            live_records: 0,
        }],
    )
    .await
    .unwrap();
    writer.binding(700, "name").await.unwrap();
    let mut rule_map = crate::types::common::new_map();
    rule_map.insert(
        "path".to_string(),
        QueryValue::List(vec![QueryValue::Str("name".to_string())]),
    );
    rule_map.insert("type".to_string(), QueryValue::Str("string".to_string()));
    rule_map.insert("required".to_string(), QueryValue::Bool(true));
    let rule = QueryValue::Map(rule_map);
    let schema = QueryValue::List(vec![rule]);
    let store = home
        .prepare_seed_schema(&image, "app", "main", &[("items".into(), schema, 9)])
        .await
        .unwrap();
    assert!(home.system_store.load_tables().await.unwrap().is_empty());
    let bytes = store.get(RecordKey::from_slice(b"schemas")).await.unwrap();
    let records = decode_schema_records(&bytes).unwrap();
    assert_eq!(records[0]["schema_version"].as_i64(), Some(9));
    assert!(records[0]["store_id"].as_str().is_some());
    let manager = image.repo_interner().await.unwrap();
    let interner = manager.get().await.unwrap();
    let local = interner.get_ind("name").unwrap().id();
    assert_ne!(local, 700);
    assert_eq!(
        records[0]["schema"][0]["path"][0].as_i64(),
        Some(local as i64)
    );
    let rules = parse_schema(&records[0]["schema"], interner).unwrap();
    assert_eq!(
        rules[0].path.segments(),
        &[shamir_query_types::read::FieldId::new(local).unwrap()]
    );
    assert_eq!(image.replication_bookmark().await.unwrap(), 0);
    writer.finish(&[store]).await.unwrap();
    assert_eq!(image.replication_bookmark().await.unwrap(), 73);
}

// Counterfactual: a fresh id per call leaves the first binding behind, naming a
// validator that no longer exists.
#[tokio::test]
async fn repeated_schema_preparation_keeps_one_binding() {
    let backing = Arc::new(InMemoryRepo::new());
    let image = |backing: &Arc<InMemoryRepo>| {
        RepoInstance::new(
            "main".into(),
            BoxRepo::InMemory(Arc::clone(backing)),
            Vec::new(),
        )
    };
    let receipt = SeedReceipt {
        artifact_digest: "a".repeat(64),
        source_db: "app".into(),
        source_repo: "main".into(),
        source_identity: RepoIdentity {
            lineage_id: [8; 16],
            history_epoch: 1,
        },
        schema_digest: "b".repeat(64),
        source_version: 73,
        local_baseline: 1,
    };
    let tables = vec![SeedTable {
        name: "items".into(),
        live_records: 0,
    }];
    let mut rule = crate::types::common::new_map();
    rule.insert(
        "path".to_string(),
        QueryValue::List(vec![QueryValue::Str("name".to_string())]),
    );
    rule.insert("type".to_string(), QueryValue::Str("string".to_string()));
    let schema = [(
        "items".to_string(),
        QueryValue::List(vec![QueryValue::Map(rule)]),
        1,
    )];

    let first = image(&backing);
    let writer = SeedImageWriter::begin(first.clone(), receipt.clone(), tables.clone())
        .await
        .unwrap();
    ShamirDb::init_memory()
        .await
        .unwrap()
        .prepare_seed_schema(&first, "app", "main", &schema)
        .await
        .unwrap();
    drop(writer);

    let second = image(&backing);
    let resumed = SeedImageWriter::resume(second.clone(), receipt, tables)
        .await
        .unwrap()
        .expect("resumable");
    drop(resumed);
    ShamirDb::init_memory()
        .await
        .unwrap()
        .prepare_seed_schema(&second, "app", "main", &schema)
        .await
        .unwrap();
    let table = second.get_table("items").await.unwrap();
    assert_eq!(table.validator_bindings().len(), 1);
}

// A replica takes a schema of an earlier server as it is: `max` on a string.
#[tokio::test]
async fn a_rule_this_server_would_refuse_is_installed_on_a_replica() {
    let home = ShamirDb::init_memory().await.unwrap();
    let image = RepoInstance::new(
        "main".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        Vec::new(),
    );
    let receipt = SeedReceipt {
        artifact_digest: "a".repeat(64),
        source_db: "app".into(),
        source_repo: "main".into(),
        source_identity: RepoIdentity {
            lineage_id: [8; 16],
            history_epoch: 1,
        },
        schema_digest: "b".repeat(64),
        source_version: 73,
        local_baseline: 1,
    };
    let tables = vec![SeedTable {
        name: "items".into(),
        live_records: 0,
    }];
    let _writer = SeedImageWriter::begin(image.clone(), receipt, tables)
        .await
        .unwrap();
    let mut rule = crate::types::common::new_map();
    rule.insert(
        "path".to_string(),
        QueryValue::List(vec![QueryValue::Str("name".to_string())]),
    );
    rule.insert("type".to_string(), QueryValue::Str("string".to_string()));
    rule.insert("max".to_string(), QueryValue::Int(5));
    let schema = QueryValue::List(vec![QueryValue::Map(rule)]);

    home.prepare_seed_schema(&image, "app", "main", &[("items".into(), schema, 1)])
        .await
        .unwrap();

    let table = image.get_table("items").await.unwrap();
    assert_eq!(table.validator_bindings().len(), 1);
}
