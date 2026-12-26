//! #2569: what a table rebuilds when it opens comes from the rows a reader
//! sees (the version log), not from the inert `__data__` store.

use std::sync::Arc;

use shamir_engine_repo::meta::recovery_marker::load_refresh_mark;
use shamir_engine_repo::RepoWriteDomain;
use shamir_index::backend::{FtsMode, IndexBackend, IndexQuery, IndexResult};
use shamir_index::kind::IndexKind;
use shamir_index::persistence::{load_index2_metadata, save_persisted_index2_metadata};
use shamir_index::state::IndexState;
use shamir_index::tokenizer::token_identity;
use shamir_index::vector::VectorBackend;
use shamir_query_types::admin::CreateIndexOp;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::{MvccStore, RepoTxGate, Retention};
use shamir_types::core::interner::{InternerKey, TouchInd};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::TableManager;

struct Stores {
    data: Arc<dyn Store>,
    info: Arc<dyn Store>,
    history: Arc<dyn Store>,
    gate: Arc<RepoTxGate>,
}

impl Stores {
    fn new() -> Self {
        Self {
            data: Arc::new(InMemoryStore::new()),
            info: Arc::new(InMemoryStore::new()),
            history: Arc::new(InMemoryStore::new()),
            gate: Arc::new(RepoTxGate::fresh()),
        }
    }

    /// A versioned table, opened the way the repository opens it.
    async fn open(&self) -> TableManager {
        let domain = RepoWriteDomain::new("t");
        let permit = domain.admit().await.unwrap();
        let mvcc = Arc::new(MvccStore::new(
            Arc::clone(&self.history),
            Arc::clone(&self.gate),
        ));
        mvcc.set_retention(Retention::keep_history()).unwrap();
        TableManager::open_with_domain_admitted(
            "t".into(),
            Arc::clone(&self.data),
            Arc::clone(&self.info),
            Arc::clone(&domain),
            &permit,
            Some(Arc::clone(&mvcc)),
            None,
        )
        .await
        .unwrap()
        .with_mvcc_store(mvcc)
        .with_changefeed(Arc::clone(&self.gate))
    }
}

async fn key_id(tbl: &TableManager, name: &str) -> u64 {
    let interner = tbl.interner().get().await.unwrap();
    match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    }
}

fn index_op(name: &str, kind: &str, field: u64) -> CreateIndexOp {
    let vector = kind == "vector";
    CreateIndexOp {
        create_index: name.into(),
        table: "t".into(),
        fields: vec![IdPath::new(vec![FieldId::new(field).unwrap()]).unwrap()],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some(kind.into()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: vector.then_some(3),
        vector_metric: vector.then(|| "cosine".into()),
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    }
}

fn row(emb: u64, body: u64, vector: [f64; 3], text: &str) -> InnerValue {
    let mut m = new_map();
    m.insert(
        InternerKey::new(emb),
        InnerValue::List(vector.iter().map(|f| InnerValue::F64(*f)).collect()),
    );
    m.insert(InternerKey::new(body), InnerValue::Str(text.into()));
    InnerValue::Map(m)
}

async fn backend(tbl: &TableManager, vector: bool) -> Arc<dyn IndexBackend> {
    tbl.index2_registry()
        .all_backends()
        .await
        .into_iter()
        .find(|b| matches!(b.descriptor().kind, IndexKind::Vector(_)) == vector)
        .expect("backend")
}

async fn ranked(tbl: &TableManager, query: IndexQuery) -> Vec<(RecordId, f32)> {
    let vector = matches!(query, IndexQuery::Vector { .. });
    match backend(tbl, vector).await.lookup(query).await.unwrap() {
        IndexResult::Ranked(rows) => rows,
        _ => panic!("expected a ranked result"),
    }
}

async fn nearest(tbl: &TableManager) -> Vec<RecordId> {
    let query = IndexQuery::Vector {
        vec: vec![1.0, 0.0, 0.0],
        k: 10,
        opts: Default::default(),
    };
    ranked(tbl, query)
        .await
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

async fn text_hits(tbl: &TableManager) -> Vec<(RecordId, f32)> {
    let query = IndexQuery::Fts {
        tokens: vec![token_identity("fox")],
        mode: FtsMode::OrAny,
        limit: None,
    };
    ranked(tbl, query).await
}

/// Three rows, then one update and one delete. Returns the surviving ids in
/// nearest-first order.
async fn fill(tbl: &TableManager) -> Vec<RecordId> {
    let emb = key_id(tbl, "emb").await;
    let body = key_id(tbl, "body").await;
    tbl.interner().persist().await.unwrap();
    tbl.create_index_v2(&index_op("vec_idx", "vector", emb))
        .await
        .unwrap();
    tbl.create_index_v2(&index_op("fts_idx", "fts", body))
        .await
        .unwrap();
    let first = tbl
        .insert(&row(emb, body, [1.0, 0.0, 0.0], "fox"))
        .await
        .unwrap();
    let second = tbl
        .insert(&row(emb, body, [0.0, 1.0, 0.0], "fox dog cat owl"))
        .await
        .unwrap();
    let gone = tbl
        .insert(&row(emb, body, [0.9, 0.1, 0.0], "fox hen"))
        .await
        .unwrap();
    tbl.set(second, &row(emb, body, [0.8, 0.6, 0.0], "fox fox dog"))
        .await
        .unwrap();
    assert!(tbl.delete(gone).await.unwrap());
    vec![first, second]
}

/// Red before #2569: the rebuild scanned `__data__`, which holds no row of a
/// versioned table, so the graph came back empty.
#[tokio::test]
async fn vector_index_without_a_snapshot_is_rebuilt_from_the_rows() {
    let stores = Stores::new();
    let tbl = stores.open().await;
    let expected = fill(&tbl).await;
    assert_eq!(nearest(&tbl).await, expected);
    drop(tbl);

    let tbl = stores.open().await;
    assert_eq!(nearest(&tbl).await, expected);
}

/// The table was empty and never snapshotted, so a reopen has nothing to
/// rebuild and answers empty.
#[tokio::test]
async fn empty_table_without_a_snapshot_reopens_with_an_empty_vector_index() {
    let stores = Stores::new();
    let tbl = stores.open().await;
    let emb = key_id(&tbl, "emb").await;
    tbl.interner().persist().await.unwrap();
    tbl.create_index_v2(&index_op("vec_idx", "vector", emb))
        .await
        .unwrap();
    let id = backend(&tbl, true).await.descriptor().id;
    assert_eq!(nearest(&tbl).await, Vec::<RecordId>::new());
    assert_eq!(
        tbl.index2_registry().state_of(id).await,
        Some(IndexState::Ready)
    );
    drop(tbl);
    let manifest = RecordKey::from_slice(format!("__vec_snap__{id}.manifest").as_bytes());
    assert!(
        stores.info.get(manifest).await.is_err(),
        "no snapshot was ever taken"
    );

    let tbl = stores.open().await;
    assert_eq!(nearest(&tbl).await, Vec::<RecordId>::new());
}

/// Red before #2569: the fallback of a damaged snapshot read the same empty
/// store.
#[tokio::test]
async fn vector_index_with_a_damaged_snapshot_is_rebuilt_from_the_rows() {
    let stores = Stores::new();
    let tbl = stores.open().await;
    let expected = fill(&tbl).await;
    let vector = backend(&tbl, true).await;
    let id = vector.descriptor().id;
    vector
        .as_any()
        .downcast_ref::<VectorBackend>()
        .unwrap()
        .snapshot_now(&stores.info)
        .await
        .unwrap();
    drop(vector);
    drop(tbl);
    let manifest = RecordKey::from_slice(format!("__vec_snap__{id}.manifest").as_bytes());
    assert!(
        stores.info.get(manifest.clone()).await.is_ok(),
        "a snapshot"
    );
    stores
        .info
        .set(manifest, bytes::Bytes::from_static(b"damaged"))
        .await
        .unwrap();

    let tbl = stores.open().await;
    assert_eq!(nearest(&tbl).await, expected);
}

/// Red before #2569: the statistics were rebuilt from no rows, so the scores
/// changed after a restart.
#[tokio::test]
async fn ranked_search_scores_survive_a_restart() {
    let stores = Stores::new();
    let tbl = stores.open().await;
    fill(&tbl).await;
    let before = text_hits(&tbl).await;
    assert_eq!(before.len(), 2);
    drop(tbl);

    let tbl = stores.open().await;
    assert_eq!(text_hits(&tbl).await, before);

    // The pass after WAL replay replaces the statistics, it does not add.
    tbl.refresh_index2_after_replay().await.unwrap();
    assert_eq!(text_hits(&tbl).await, before);
}

/// The open backfills a `Building` index, then the pass after replay starts it
/// over and fails on a replayed row. Red before: the failure lived in memory
/// only and the stored index stayed `Ready` with part of its postings.
#[tokio::test]
async fn failed_refresh_of_a_building_index_is_persisted() {
    let stores = Stores::new();
    let tbl = stores.open().await;
    let body = key_id(&tbl, "body").await;
    let emb = key_id(&tbl, "emb").await;
    tbl.interner().persist().await.unwrap();
    let mut op = index_op("fts_idx", "fts", body);
    op.fts_tokenizer = Some("ngram3".into());
    tbl.create_index_v2(&op).await.unwrap();
    tbl.insert(&row(emb, body, [1.0, 0.0, 0.0], "fox"))
        .await
        .unwrap();
    drop(tbl);
    let (_, mut persisted) = load_index2_metadata(&stores.info).await.unwrap().unwrap();
    persisted.descriptors[0].state = IndexState::Building;
    save_persisted_index2_metadata(persisted, &stores.info)
        .await
        .unwrap();

    let tbl = stores.open().await;
    // A replayed row: in the version log, over the ngram token budget.
    let huge = row(emb, body, [1.0, 0.0, 0.0], &"a".repeat(1_048_580));
    tbl.mvcc_store_ref()
        .unwrap()
        .set_versioned(
            RecordKey::from_slice(RecordId::new().as_bytes()),
            huge.to_bytes().unwrap(),
        )
        .await
        .unwrap();
    tbl.refresh_index2_after_replay().await.unwrap();

    let (_, persisted) = load_index2_metadata(&stores.info).await.unwrap().unwrap();
    assert_eq!(persisted.descriptors[0].state, IndexState::Failed);
}

/// A restore that fails once: the writes of that time never reach the backend.
/// Red before: the next open loaded the old snapshot and missed them for good.
#[tokio::test]
async fn vector_index_that_failed_to_restore_is_built_from_the_rows() {
    let stores = Stores::new();
    let tbl = stores.open().await;
    let mut expected = fill(&tbl).await;
    let emb = key_id(&tbl, "emb").await;
    let body = key_id(&tbl, "body").await;
    let vector = backend(&tbl, true).await;
    let id = vector.descriptor().id;
    vector
        .as_any()
        .downcast_ref::<VectorBackend>()
        .unwrap()
        .snapshot_now(&stores.info)
        .await
        .unwrap();
    drop(vector);
    drop(tbl);
    let chunk = RecordKey::from_slice(format!("__vec_snap__{id}.delta.0000000009").as_bytes());
    stores
        .info
        .set(chunk.clone(), bytes::Bytes::from_static(b"damaged"))
        .await
        .unwrap();

    let tbl = stores.open().await;
    assert_eq!(
        tbl.index2_registry().state_of(id).await,
        Some(IndexState::Failed)
    );
    let missed = RecordId::new();
    tbl.mvcc_store_ref()
        .unwrap()
        .set_versioned(
            RecordKey::from_slice(missed.as_bytes()),
            row(emb, body, [0.5, 0.5, 0.7], "owl").to_bytes().unwrap(),
        )
        .await
        .unwrap();
    drop(tbl);
    stores.info.remove(chunk).await.unwrap();

    let tbl = stores.open().await;
    expected.push(missed);
    assert_eq!(nearest(&tbl).await, expected);
}

/// Red before: the duplicates failed the repair, and with it every open.
#[tokio::test]
async fn unique_index_rebuilt_over_duplicates_refuses_writes_of_its_fields() {
    duplicates_close_only_their_index(false).await;
}

/// The process dies in the rebuild, before the index is marked as unusable.
#[tokio::test]
async fn interrupted_rebuild_over_duplicates_still_opens_the_table() {
    duplicates_close_only_their_index(true).await;
}

async fn duplicates_close_only_their_index(interrupted: bool) {
    let stores = Stores::new();
    let tbl = stores.open().await;
    let emb = key_id(&tbl, "emb").await;
    let body = key_id(&tbl, "body").await;
    tbl.interner().persist().await.unwrap();
    tbl.create_unique_index("uniq", &["body"]).await.unwrap();
    let value = |text: &str| row(emb, body, [1.0, 0.0, 0.0], text);
    tbl.insert(&value("x")).await.unwrap();
    // The damage: a second row with the same value behind the index's back.
    let twin = RecordId::new();
    tbl.mvcc_store_ref()
        .unwrap()
        .set_versioned(
            RecordKey::from_slice(twin.as_bytes()),
            value("x").to_bytes().unwrap(),
        )
        .await
        .unwrap();

    if interrupted {
        tbl.mark_needs_refresh(|mark| mark.base = true)
            .await
            .unwrap();
        shamir_index::persistence::clear_identity_markers(tbl.info_store())
            .await
            .unwrap();
    } else {
        let permit = tbl.write_domain.admit().await.unwrap();
        tbl.rerun_identity_migration_admitted(&permit)
            .await
            .unwrap();
        assert!(
            load_refresh_mark(tbl.info_store()).await.unwrap().base,
            "a repair that dies must be known as one"
        );
    }
    drop(tbl);

    let tbl = stores.open().await;
    for text in ["x", "y"] {
        let error = tbl.insert(&value(text)).await.unwrap_err();
        assert!(error.to_string().contains("unusable"), "{error}");
    }
    tbl.insert(&InnerValue::Map(new_map())).await.unwrap();
    assert!(tbl.delete(twin).await.unwrap());
    assert!(tbl.drop_unique_index("uniq", None).await.unwrap());
    tbl.create_unique_index("uniq", &["body"]).await.unwrap();
    assert!(matches!(
        tbl.insert(&value("x")).await,
        Err(DbError::DuplicateKey(_))
    ));
}
