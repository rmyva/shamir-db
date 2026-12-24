//! The doctor compares the "value - row" pairs, not the number of entries.

use std::sync::Arc;

use futures::StreamExt;

use crate::repo::RepoInstance;
use crate::table::{TableConfig, TableManager};
use shamir_engine_repo::repo_types::BoxRepo;
use shamir_index::base_index::index_record_key::IndexRecordKey;
use shamir_index::posting_layout::type_tag;
use shamir_query_types::admin::types::CreateIndexOp;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_storage::types::{RecordKey, Store};
use shamir_types::core::interner::{InternerKey, TouchInd};
use shamir_types::core::sorted_index_layout::sorted_prefix;
use shamir_types::types::common::new_map_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

const ROWS: usize = 6;

async fn key_id(table: &TableManager, name: &str) -> u64 {
    let interner = table.interner().get().await.unwrap();
    match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    }
}

/// An index2 create op on the id channel, which the builder does not produce.
fn index2_op(name: &str, kind: &str, field: u64) -> CreateIndexOp {
    let path = IdPath::new(vec![FieldId::new(field).expect("nonzero id")]).expect("nonempty path");
    CreateIndexOp {
        create_index: name.into(),
        table: "t".into(),
        fields: vec![path],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some(kind.into()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: (kind == "functional").then(|| "lower".into()),
        functional_args: None,
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    }
}

/// One table with an index of every stored family over the field `name`.
async fn indexed_table() -> (TableManager, RepoInstance) {
    let repo = RepoInstance::new(
        "pairs".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        Vec::new(),
    );
    repo.add_table_for_test(TableConfig::new("t"));
    let table = repo.get_table("t").await.unwrap();
    let field = key_id(&table, "name").await;
    table.create_index("by_name", &["name"]).await.unwrap();
    table
        .create_unique_index("one_name", &["name"])
        .await
        .unwrap();
    table
        .create_sorted_index("name_order", &["name"])
        .await
        .unwrap();
    for (index, kind) in [("lower_name", "functional"), ("name_text", "fts")] {
        table
            .create_index_v2(&index2_op(index, kind, field))
            .await
            .unwrap();
    }
    for i in 0..ROWS {
        let mut row = new_map_wc(1);
        row.insert(InternerKey::new(field), InnerValue::Str(format!("word{i}")));
        table.insert(&InnerValue::Map(row)).await.unwrap();
    }
    assert!(table.verify().await.unwrap().is_healthy());
    (table, repo)
}

async fn entries(store: &Arc<dyn Store>, prefix: Vec<u8>) -> Vec<(RecordKey, bytes::Bytes)> {
    let mut found = Vec::new();
    let mut stream = store.scan_prefix_stream(prefix.into(), 64);
    while let Some(batch) = stream.next().await {
        found.extend(batch.unwrap());
    }
    found
}

/// The key of the same value for a row that does not exist.
fn for_another_row(key: &RecordKey) -> RecordKey {
    let bytes: &[u8] = key.as_ref();
    let mut other = bytes[..bytes.len() - 16].to_vec();
    other.extend_from_slice(RecordId::new().as_bytes());
    bytes::Bytes::from(other).into()
}

/// The entry prefix of every family whose keys end in the record id.
async fn prefixes(table: &TableManager) -> Vec<Vec<u8>> {
    let regular = table.index_manager_ref().iter_indexes().next().unwrap();
    let sorted = table.sorted_indexes().iter_indexes().remove(0);
    let mut prefixes = vec![
        IndexRecordKey::new(false, regular.name_interned)
            .to_prefix_bytes()
            .to_vec(),
        sorted_prefix(sorted.name_interned).to_vec(),
    ];
    for desc in table.index2_registry().all_descriptors().await {
        let mut prefix = desc.id.to_le_bytes().to_vec();
        prefix.push(if desc.name == "lower_name" {
            type_tag::FUNCTIONAL_V2
        } else {
            type_tag::FTS_V2
        });
        prefixes.push(prefix);
    }
    prefixes
}

/// Red before: one missing and one surplus entry left the count as it was, and
/// `repair` never touched a `Ready` index2 backend.
#[tokio::test]
async fn a_missing_and_a_surplus_entry_are_found_and_repaired() {
    for family in 0..4 {
        let (table, _repo) = indexed_table().await;
        let store = Arc::clone(table.info_store());
        let prefix = prefixes(&table).await.remove(family);
        let before = entries(&store, prefix.clone()).await;
        assert_eq!(before.len(), ROWS, "family {family}");
        let (key, value) = before[0].clone();
        store.set(for_another_row(&key), value).await.unwrap();
        store.remove(key).await.unwrap();

        let report = table.verify().await.unwrap();
        assert!(!report.is_healthy(), "family {family}: {report:?}");

        table.repair().await.unwrap();
        let report = table.verify().await.unwrap();
        assert!(report.is_healthy(), "family {family}: {report:?}");
        assert_eq!(entries(&store, prefix).await.len(), ROWS);
    }
}

/// Red before: the entry is there, so the count agreed, whatever it said.
#[tokio::test]
async fn a_wrong_entry_is_found_and_repaired() {
    let (table, _repo) = indexed_table().await;
    let store = Arc::clone(table.info_store());
    let unique = table
        .index_manager_ref()
        .iter_unique_indexes()
        .next()
        .unwrap();
    let prefix = IndexRecordKey::new(true, unique.name_interned)
        .to_prefix_bytes()
        .to_vec();
    let (key, value) = entries(&store, prefix.clone()).await.remove(0);
    let stranger = bytes::Bytes::copy_from_slice(RecordId::new().as_bytes());
    store.set(key.clone(), stranger).await.unwrap();

    assert!(!table.verify().await.unwrap().is_healthy());

    table.repair().await.unwrap();
    assert!(table.verify().await.unwrap().is_healthy());
    assert_eq!(store.get(key).await.unwrap(), value);
}
