//! #2569: indexes an open builds from the rows, while a committed row is
//! still only in the WAL; and what a later open repairs again.

use std::sync::Arc;
#[cfg(feature = "fjall")]
use std::time::Duration;

use bytes::Bytes;
use futures::StreamExt;

#[cfg(feature = "fjall")]
use crate::repo::BoxRepoFactory;
use crate::repo::{BoxRepo, RepoInstance};
use crate::table::table_manager::table_token_for;
use crate::table::{TableConfig, TableManager};
use shamir_index::backend::{IndexQuery, IndexResult};
use shamir_index::base_index::index_manager::HashRenameTombstone;
use shamir_index::persistence::{
    clear_identity_markers, load_index2_metadata, save_persisted_index2_metadata,
};
use shamir_index::state::IndexState;
use shamir_query_types::admin::CreateIndexOp;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_storage::storage_in_memory::InMemoryRepo;
#[cfg(feature = "fjall")]
use shamir_tx::IsolationLevel;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use shamir_wal::{WalDurability, WalEntryV2, WalOpV2};

const WAL_ROW: RecordId = RecordId([7; 16]);

fn open(store: &Arc<InMemoryRepo>) -> RepoInstance {
    RepoInstance::new(
        "test".into(),
        BoxRepo::InMemory(Arc::clone(store)),
        vec![TableConfig::new("t")],
    )
}

async fn key_id(table: &TableManager, name: &str) -> u64 {
    let interner = table.interner().get().await.unwrap();
    interner.touch_ind(name).unwrap().into_key().id()
}

async fn row(table: &TableManager, email: &str) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let mut map = new_map();
    map.insert(
        interner.touch_ind("email").unwrap().into_key(),
        InnerValue::Str(email.into()),
    );
    InnerValue::Map(map)
}

/// Recovery as an open runs it: `recover_v2_inflight` is for live instances
/// and repairs no index.
async fn recover_at_open(repo: &RepoInstance) -> usize {
    let permit = repo.write_domain().admit().await.unwrap();
    repo.recover_v2_inflight_admitted(&permit).await.unwrap()
}

/// Restart over the same stores with one committed transaction that reached
/// only the WAL: replay opens the table before its rows are in the version log.
async fn restart_with_wal_ops(
    store: &Arc<InMemoryRepo>,
    old: RepoInstance,
    ops: Vec<WalOpV2>,
    version: u64,
) -> TableManager {
    settle(old).await;
    let repo = open_with_entry(store, ops, version).await;
    assert_eq!(recover_at_open(&repo).await, 1);
    repo.get_table("t").await.unwrap()
}

async fn settle(repo: RepoInstance) {
    repo.repo_interner().await.unwrap().persist().await.unwrap();
    repo.flush_buffers().await.unwrap();
}

/// A restarted instance whose WAL holds one committed transaction.
async fn open_with_entry(
    store: &Arc<InMemoryRepo>,
    ops: Vec<WalOpV2>,
    version: u64,
) -> RepoInstance {
    let repo = open(store);
    let wal = repo.repo_wal().await.unwrap();
    let entry = WalEntryV2::new(wal.fresh_txn_id(), 0, ops).with_commit_version(version);
    wal.begin_grouped(&entry, WalDurability::Buffered)
        .await
        .unwrap();
    repo
}

/// The process dies after the replay opened the table (its indexes built and
/// stored) and before the repair; then the next open. The live
/// `recover_v2_inflight` is exactly the part before the repair.
async fn restart_stopped_before_repair(
    store: &Arc<InMemoryRepo>,
    old: RepoInstance,
    body: InnerValue,
    version: u64,
) -> TableManager {
    settle(old).await;
    let stopped = open_with_entry(store, vec![put(WAL_ROW, &body)], version).await;
    assert_eq!(stopped.recover_v2_inflight().await.unwrap(), 1);
    settle(stopped).await;
    let repo = open_with_entry(store, vec![put(WAL_ROW, &body)], version).await;
    assert_eq!(recover_at_open(&repo).await, 1);
    repo.get_table("t").await.unwrap()
}

fn put(rid: RecordId, body: &InnerValue) -> WalOpV2 {
    WalOpV2::Put {
        table_id_interned: table_token_for("t"),
        rid,
        body: body.to_bytes().unwrap(),
    }
}

async fn restart_with_wal_row(
    store: &Arc<InMemoryRepo>,
    old: RepoInstance,
    body: InnerValue,
    version: u64,
) -> TableManager {
    restart_with_wal_ops(store, old, vec![put(WAL_ROW, &body)], version).await
}

fn version_of(table: &TableManager, id: RecordId) -> u64 {
    table
        .mvcc_store_ref()
        .unwrap()
        .version_of(id.to_bytes().as_ref())
}

fn index_op(name: &str, kind: &str, field: u64) -> CreateIndexOp {
    let vector = kind == "vector";
    CreateIndexOp {
        create_index: name.into(),
        table: "t".into(),
        fields: vec![IdPath::new(vec![FieldId::new(field).unwrap()]).unwrap()],
        unique: false,
        sorted: false,
        repo: "test".into(),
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

async fn vector_row(table: &TableManager, vector: [f64; 3]) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let mut map = new_map();
    map.insert(
        interner.touch_ind("emb").unwrap().into_key(),
        InnerValue::List(vector.iter().map(|f| InnerValue::F64(*f)).collect()),
    );
    InnerValue::Map(map)
}

async fn vector_table(store: &Arc<InMemoryRepo>) -> (RepoInstance, TableManager) {
    let repo = open(store);
    let table = repo.get_table("t").await.unwrap();
    let emb = key_id(&table, "emb").await;
    table
        .create_index_v2(&index_op("vec", "vector", emb))
        .await
        .unwrap();
    (repo, table)
}

async fn nearest(table: &TableManager, query: [f32; 3]) -> Vec<RecordId> {
    let backends = table.index2_registry().all_backends().await;
    let query = IndexQuery::Vector {
        vec: query.to_vec(),
        k: 10,
        opts: Default::default(),
    };
    match backends[0].lookup(query).await.unwrap() {
        IndexResult::Ranked(rows) => rows.into_iter().map(|(id, _)| id).collect(),
        _ => panic!("expected a ranked result"),
    }
}

/// Delta chunks of the table's vector indexes.
async fn delta_chunks(table: &TableManager) -> Vec<(Vec<u8>, Bytes)> {
    let mut stream = table
        .info_store()
        .scan_prefix_stream("__vec_snap__".into(), 100);
    let mut chunks = Vec::new();
    while let Some(batch) = stream.next().await {
        for (key, bytes) in batch.unwrap() {
            if key.as_slice().windows(7).any(|part| part == b".delta.") {
                chunks.push((key.as_slice().to_vec(), bytes));
            }
        }
    }
    chunks.sort_unstable();
    chunks
}

/// A table with one indexed row; returns the version of that row.
async fn seeded(store: &Arc<InMemoryRepo>) -> (RepoInstance, TableManager, u64) {
    let repo = open(store);
    let table = repo.get_table("t").await.unwrap();
    table.create_index("old", &["email"]).await.unwrap();
    let id = table.insert(&row(&table, "alpha").await).await.unwrap();
    let version = version_of(&table, id);
    (repo, table, version)
}

async fn holds_wal_row(table: &TableManager, index: &str) -> bool {
    table
        .lookup_by_index(index, &[InnerValue::Str("beta".into())])
        .await
        .unwrap()
        .contains(&WAL_ROW)
}

/// Red before: the rename finished by the open built the new index without
/// the row, and from a dictionary that was not the repository's.
#[tokio::test]
async fn hash_rename_finished_by_the_open_holds_the_wal_row() {
    let store = Arc::new(InMemoryRepo::new());
    let (repo, table, version) = seeded(&store).await;
    let old_id = key_id(&table, "old").await;
    table
        .index_manager_ref()
        .add_to_renaming(
            false,
            old_id,
            HashRenameTombstone {
                old_name: "old".into(),
                new_name: "new".into(),
                paths: vec!["email".into()],
                op_id: None,
            },
        )
        .await
        .unwrap();
    let body = row(&table, "beta").await;
    drop(table);

    let table = restart_with_wal_row(&store, repo, body, version + 1).await;
    assert!(holds_wal_row(&table, "new").await);
}

/// Red before: the tombstone was gone, and nothing else said the index lacked
/// the row.
#[tokio::test]
async fn stop_before_repair_keeps_the_hash_rename_due() {
    let store = Arc::new(InMemoryRepo::new());
    let (repo, table, version) = seeded(&store).await;
    let old_id = key_id(&table, "old").await;
    table
        .index_manager_ref()
        .add_to_renaming(
            false,
            old_id,
            HashRenameTombstone {
                old_name: "old".into(),
                new_name: "new".into(),
                paths: vec!["email".into()],
                op_id: None,
            },
        )
        .await
        .unwrap();
    let body = row(&table, "beta").await;
    drop(table);

    let table = restart_stopped_before_repair(&store, repo, body, version + 1).await;
    assert!(holds_wal_row(&table, "new").await);
}

/// Red before: the identity migration of the open built the index without the
/// row, and a frame with no index op did not start it again.
#[tokio::test]
async fn identity_migration_of_the_open_holds_the_wal_row() {
    let store = Arc::new(InMemoryRepo::new());
    let (repo, table, version) = seeded(&store).await;
    clear_identity_markers(table.info_store()).await.unwrap();
    let body = row(&table, "beta").await;
    drop(table);

    let table = restart_with_wal_row(&store, repo, body, version + 1).await;
    assert!(holds_wal_row(&table, "old").await);
}

/// Red before: `idv` = 2 was stored, the next open migrated nothing.
#[tokio::test]
async fn stop_before_repair_keeps_the_migration_due() {
    let store = Arc::new(InMemoryRepo::new());
    let (repo, table, version) = seeded(&store).await;
    clear_identity_markers(table.info_store()).await.unwrap();
    let body = row(&table, "beta").await;
    drop(table);

    let table = restart_stopped_before_repair(&store, repo, body, version + 1).await;
    assert!(holds_wal_row(&table, "old").await);
}

/// The index2 `Building` branch: the backfill of the open read the log before
/// the replay, so the pass after it starts the index over.
#[tokio::test]
async fn building_index2_backfilled_by_the_open_holds_the_wal_row() {
    let store = Arc::new(InMemoryRepo::new());
    let (repo, table, version) = seeded(&store).await;
    let email = key_id(&table, "email").await;
    table
        .create_index_v2(&index_op("text", "fts", email))
        .await
        .unwrap();
    let (_, mut persisted) = load_index2_metadata(table.info_store())
        .await
        .unwrap()
        .unwrap();
    for descriptor in &mut persisted.descriptors {
        descriptor.state = IndexState::Building;
    }
    save_persisted_index2_metadata(persisted, table.info_store())
        .await
        .unwrap();
    let body = row(&table, "beta").await;
    drop(table);

    let table = restart_with_wal_row(&store, repo, body, version + 1).await;
    let backends = table.index2_registry().all_backends().await;
    let ranked = backends[0]
        .as_any()
        .downcast_ref::<shamir_index::fts_ranked_backend::FtsRankedBackend>()
        .unwrap();
    assert_eq!(ranked.doc_count(), 2);
}

/// Red before: the index was stored `Ready` without the row.
#[tokio::test]
async fn stop_before_repair_keeps_the_index2_backfill_due() {
    let store = Arc::new(InMemoryRepo::new());
    let (repo, table, version) = seeded(&store).await;
    let email = key_id(&table, "email").await;
    table
        .create_index_v2(&index_op("text", "fts", email))
        .await
        .unwrap();
    let (_, mut persisted) = load_index2_metadata(table.info_store())
        .await
        .unwrap()
        .unwrap();
    for descriptor in &mut persisted.descriptors {
        descriptor.state = IndexState::Building;
    }
    save_persisted_index2_metadata(persisted, table.info_store())
        .await
        .unwrap();
    let body = row(&table, "beta").await;
    drop(table);

    let table = restart_stopped_before_repair(&store, repo, body, version + 1).await;
    let backends = table.index2_registry().all_backends().await;
    let ranked = backends[0]
        .as_any()
        .downcast_ref::<shamir_index::fts_ranked_backend::FtsRankedBackend>()
        .unwrap();
    assert_eq!(ranked.doc_count(), 2);
}

/// An update and a delete that exist only in the WAL.
#[tokio::test]
async fn vector_index_follows_an_update_and_a_delete_of_the_wal() {
    let store = Arc::new(InMemoryRepo::new());
    let (repo, table) = vector_table(&store).await;
    let mut ids = Vec::new();
    for vector in [[1.0, 0.0, 0.0], [0.0, 0.9, 0.1], [0.5, 0.5, 0.0]] {
        let row = vector_row(&table, vector).await;
        ids.push(table.insert(&row).await.unwrap());
    }
    let version = version_of(&table, ids[2]);
    let moved = vector_row(&table, [0.0, 1.0, 0.0]).await;
    drop(table);

    let ops = vec![
        put(ids[0], &moved),
        WalOpV2::Delete {
            table_id_interned: table_token_for("t"),
            rid: ids[1],
        },
    ];
    let table = restart_with_wal_ops(&store, repo, ops, version + 1).await;
    assert_eq!(nearest(&table, [0.0, 1.0, 0.0]).await, vec![ids[0], ids[2]]);
}

#[tokio::test]
async fn direct_deltas_skip_unchanged_vectors_but_fence_vectorless_reinserts() {
    let store = Arc::new(InMemoryRepo::new());
    let (_repo, table) = vector_table(&store).await;
    let absent = InnerValue::Map(new_map());
    let id = table.insert(&absent).await.unwrap();
    assert!(delta_chunks(&table).await.is_empty());

    let mut many = Vec::new();
    for y in [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0] {
        many.push(vector_row(&table, [1.0, y, 0.0]).await);
    }
    table.insert_many(&many).await.unwrap();
    let batch_chunks = delta_chunks(&table).await;
    assert_eq!(batch_chunks.len(), many.len());
    assert_eq!(nearest(&table, [1.0, 0.0, 0.0]).await.len(), many.len());

    let first = vector_row(&table, [1.0, 0.0, 0.0]).await;
    assert!(!table.set(id, &first).await.unwrap());
    let written = delta_chunks(&table).await;
    assert_eq!(written.len(), many.len() + 1);
    let mut edited = first;
    let interner = table.interner().get().await.unwrap();
    if let InnerValue::Map(fields) = &mut edited {
        fields.insert(
            interner.touch_ind("email").unwrap().into_key(),
            InnerValue::Str("changed".into()),
        );
    }
    assert!(!table.set(id, &edited).await.unwrap());
    assert_eq!(delta_chunks(&table).await, written);

    let moved = vector_row(&table, [0.0, 1.0, 0.0]).await;
    assert!(!table.set(id, &moved).await.unwrap());
    assert_eq!(delta_chunks(&table).await.len(), many.len() + 2);
    let absent = InnerValue::Map(new_map());
    assert!(!table.set(id, &absent).await.unwrap());
    let vectorless = delta_chunks(&table).await;
    assert_eq!(vectorless.len(), many.len() + 3);
    assert!(table.delete(id).await.unwrap());
    assert_eq!(delta_chunks(&table).await, vectorless);
    assert!(table.set(id, &absent).await.unwrap());
    assert_eq!(delta_chunks(&table).await, vectorless);
    assert_eq!(nearest(&table, [0.0, 1.0, 0.0]).await.len(), many.len());
}

/// Red before: the repair appended to a `Failed` backend, whose chunk counter
/// nothing had set.
#[tokio::test]
async fn failed_vector_backend_is_left_alone() {
    let store = Arc::new(InMemoryRepo::new());
    let (repo, table) = vector_table(&store).await;
    let first = vector_row(&table, [1.0, 0.0, 0.0]).await;
    let id = table.insert(&first).await.unwrap();
    let version = version_of(&table, id);
    let (_, mut persisted) = load_index2_metadata(table.info_store())
        .await
        .unwrap()
        .unwrap();
    persisted.descriptors[0].state = IndexState::Failed;
    save_persisted_index2_metadata(persisted, table.info_store())
        .await
        .unwrap();
    let body = vector_row(&table, [0.0, 1.0, 0.0]).await;
    let before = delta_chunks(&table).await;
    assert_eq!(before.len(), 1);
    drop(table);

    let table = restart_with_wal_row(&store, repo, body, version + 1).await;
    assert_eq!(delta_chunks(&table).await, before);
}

#[cfg(feature = "fjall")]
async fn open_disk(path: &std::path::Path) -> RepoInstance {
    RepoInstance::from_factory(
        "test".into(),
        BoxRepoFactory::fjall_raw(path.to_path_buf()),
        vec![TableConfig::new("t")],
    )
    .await
    .unwrap()
}

#[cfg(feature = "fjall")]
async fn commit_vector(repo: &RepoInstance, vector: [f64; 3]) {
    let table = repo.get_table("t").await.unwrap();
    let row = vector_row(&table, vector).await;
    let (mut tx, pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    table.insert_tx(&row, Some(&mut tx)).await.unwrap();
    repo.commit_tx(tx).await.unwrap();
    drop(pin);
}

#[cfg(feature = "fjall")]
async fn close(repo: RepoInstance) {
    repo.stop_journal_writer_for_test().await.unwrap();
    repo.close_for_reopen().await;
}

#[cfg(feature = "fjall")]
async fn chunks_of(repo: &RepoInstance) -> usize {
    delta_chunks(&repo.get_table("t").await.unwrap())
        .await
        .len()
}

/// Red before: the WAL keeps its frames after a clean stop, and every open
/// appended their vectors once more.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn delta_log_grows_only_for_frames_nothing_proves() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data");
    std::fs::create_dir_all(&path).unwrap();
    let repo = open_disk(&path).await;
    {
        let table = repo.get_table("t").await.unwrap();
        let emb = key_id(&table, "emb").await;
        table
            .create_index_v2(&index_op("vec", "vector", emb))
            .await
            .unwrap();
    }
    commit_vector(&repo, [1.0, 0.0, 0.0]).await;
    commit_vector(&repo, [0.0, 1.0, 0.0]).await;
    let written = chunks_of(&repo).await;

    // Clean stop and reopen, twice.
    let mut repo = repo;
    for _ in 0..2 {
        repo.shutdown_clean(Duration::from_secs(30)).await.unwrap();
        close(repo).await;
        repo = open_disk(&path).await;
        assert_eq!(chunks_of(&repo).await, written);
    }

    // A live instance is not repaired.
    repo.recover_v2_inflight().await.unwrap();
    assert_eq!(chunks_of(&repo).await, written);

    // One commit, then two unclean stops: repaired once.
    commit_vector(&repo, [0.0, 0.0, 1.0]).await;
    let written = chunks_of(&repo).await;
    close(repo).await;
    let repo = open_disk(&path).await;
    assert_eq!(chunks_of(&repo).await, written + 1);
    close(repo).await;
    let repo = open_disk(&path).await;
    assert_eq!(chunks_of(&repo).await, written + 1);
    close(repo).await;
}
