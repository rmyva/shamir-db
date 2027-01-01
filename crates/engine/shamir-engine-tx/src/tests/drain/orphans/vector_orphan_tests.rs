//! A post-WAL unwind loses the staged vector before its delta append.

use std::path::Path;
use std::time::Duration;

use futures::StreamExt;
use shamir_index::backend::{IndexQuery, IndexResult};
use shamir_index::vector::vector_backend::VectorBackend;
use shamir_query_types::admin::CreateIndexOp;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_tx::IsolationLevel;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use super::post_wal_orphan_ordering_tests::{install_hook, panic_post_wal};
use crate::repo::{BoxRepoFactory, RepoInstance};
use crate::table::{TableConfig, TableManager};

async fn open(path: &Path) -> RepoInstance {
    RepoInstance::from_factory(
        "vector_orphan".into(),
        BoxRepoFactory::fjall_raw(path.to_path_buf()),
        vec![TableConfig::new("a")],
    )
    .await
    .unwrap()
}

async fn hits(table: &TableManager) -> Vec<RecordId> {
    let backends = table.index2_registry().all_backends().await;
    let query = IndexQuery::Vector {
        vec: vec![1.0, 0.0, 0.0],
        k: 10,
        opts: Default::default(),
    };
    match backends[0].lookup(query).await.unwrap() {
        IndexResult::Ranked(rows) => rows.into_iter().map(|(id, _)| id).collect(),
        _ => panic!("expected ranked search"),
    }
}

async fn chunks(table: &TableManager) -> usize {
    let mut stream = table
        .info_store()
        .scan_prefix_stream("__vec_snap__".into(), 100);
    let mut count = 0;
    while let Some(batch) = stream.next().await {
        count += batch
            .unwrap()
            .iter()
            .filter(|(key, _)| key.as_slice().windows(7).any(|part| part == b".delta."))
            .count();
    }
    count
}

#[tokio::test]
async fn parked_orphan_repairs_vector_prefix_and_direct_reinsert_survives_reopen() {
    let hook = install_hook("vector_orphan");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data");
    std::fs::create_dir_all(&path).unwrap();
    let repo = open(&path).await;
    let table = repo.get_table("a").await.unwrap();
    let field = table
        .interner()
        .get()
        .await
        .unwrap()
        .touch_ind("emb")
        .unwrap()
        .into_key();
    table
        .create_index_v2(&CreateIndexOp {
            create_index: "vec".into(),
            table: "a".into(),
            fields: vec![IdPath::new(vec![FieldId::new(field.id()).unwrap()]).unwrap()],
            unique: false,
            sorted: false,
            repo: "vector_orphan".into(),
            index_type: Some("vector".into()),
            fts_tokenizer: None,
            fts_language: None,
            functional_op: None,
            functional_args: None,
            vector_dim: Some(3),
            vector_metric: Some("cosine".into()),
            vector_quantization: None,
            include: Vec::new(),
            if_not_exists: false,
        })
        .await
        .unwrap();
    table.interner().persist().await.unwrap();
    let row = |x, y, z| {
        let mut map = new_map();
        map.insert(
            field.clone(),
            InnerValue::List(vec![
                InnerValue::F64(x),
                InnerValue::F64(y),
                InnerValue::F64(z),
            ]),
        );
        InnerValue::Map(map)
    };

    let (mut tx, pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let gone = table
        .insert_tx(&row(1.0, 0.0, 0.0), Some(&mut tx))
        .await
        .unwrap();
    let kept = table
        .insert_tx(&row(0.0, 1.0, 0.0), Some(&mut tx))
        .await
        .unwrap();
    let version = panic_post_wal(&repo, &hook, tx).await;
    drop(pin);
    assert_eq!(chunks(&table).await, 0);

    // A predecessor that never takes its turn: the chunk before the orphan's,
    // held to the end. A removal of no row, so a replay of it changes nothing.
    let backends = table.index2_registry().all_backends().await;
    let (parked_chunk, parked) = shamir_index::append_ticket(
        backends[0].clone(),
        table.info_store(),
        &[],
        &[RecordId::new()],
    )
    .await
    .unwrap()
    .unwrap();

    let gate = repo.tx_gate().await.unwrap();
    assert!(gate.is_orphaned_post_wal(version));
    // A deadline against a hang only: the pass must not wait for `parked`.
    let drained = tokio::time::timeout(
        Duration::from_secs(45),
        repo.drainer().drain_all(&repo.core),
    )
    .await
    .expect("the orphan promotion waited for its predecessor");
    assert_eq!(drained.unwrap(), 1);
    assert!(!gate.is_orphaned_post_wal(version));
    assert_eq!(gate.durable_watermark(), version);
    assert_eq!(chunks(&table).await, 2);
    assert_eq!(hits(&table).await.len(), 2);

    let vector = backends[0]
        .as_any()
        .downcast_ref::<VectorBackend>()
        .unwrap();
    assert_eq!(vector.applied_prefix(), parked_chunk);
    parked.release_turn();
    backends[0].mark_delta_applied(parked_chunk);
    drop(parked);
    assert_eq!(vector.applied_prefix(), 2);
    assert!(table.delete(gone).await.unwrap());
    assert_eq!(vector.applied_prefix(), 3);
    assert_eq!(chunks(&table).await, 3);
    assert_eq!(hits(&table).await, vec![kept]);

    assert!(table.set(gone, &row(0.0, 0.0, 1.0)).await.unwrap());
    assert_eq!(vector.applied_prefix(), 4);
    assert_eq!(chunks(&table).await, 4);
    assert_eq!(hits(&table).await.len(), 2);

    // A late graph-only tombstone older than the orphan cannot erase its survivor.
    table
        .put_row_vectors(&backends[0], version - 1, &[], &[kept])
        .await
        .unwrap();
    assert_eq!(hits(&table).await.len(), 2);
    drop(backends);
    drop(gate);
    drop(table);
    repo.shutdown_clean(Duration::from_secs(30)).await.unwrap();
    repo.stop_journal_writer_for_test().await.unwrap();
    repo.close_for_reopen().await;

    let reopened = open(&path).await;
    let table = reopened.get_table("a").await.unwrap();
    assert!(table.get(gone).await.is_ok());
    assert_eq!(hits(&table).await.len(), 2);
}
