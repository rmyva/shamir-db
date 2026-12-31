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

use super::orphan_beside_build_tests::{row as other_row, within};
use super::post_wal_orphan_ordering_tests::{install_hook, panic_post_wal};
use crate::repo::{BoxRepoFactory, RepoInstance};
use crate::table::{TableConfig, TableManager};

async fn open(path: &Path) -> RepoInstance {
    RepoInstance::from_factory(
        "vector_orphan".into(),
        BoxRepoFactory::fjall_raw(path.to_path_buf()),
        vec![TableConfig::new("a"), TableConfig::new("b")],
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
async fn parked_orphan_allows_direct_delete_and_unrelated_replay_before_reopen() {
    let hook = install_hook("vector_orphan");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data");
    std::fs::create_dir_all(&path).unwrap();
    let repo = open(&path).await;
    let table = repo.get_table("a").await.unwrap();
    let key = table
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
            fields: vec![IdPath::new(vec![FieldId::new(key.id()).unwrap()]).unwrap()],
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
    let row = |x, y| {
        let mut map = new_map();
        map.insert(
            key.clone(),
            InnerValue::List(vec![
                InnerValue::F64(x),
                InnerValue::F64(y),
                InnerValue::F64(0.0),
            ]),
        );
        InnerValue::Map(map)
    };
    let (mut tx, pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let gone = table
        .insert_tx(&row(1.0, 0.0), Some(&mut tx))
        .await
        .unwrap();
    let kept = table
        .insert_tx(&row(0.0, 1.0), Some(&mut tx))
        .await
        .unwrap();
    let version = within("orphan", panic_post_wal(&repo, &hook, tx)).await;
    drop(pin);
    assert_eq!(chunks(&table).await, 0);
    // Hold a real predecessor turn (an older tombstone for the survivor).
    // The wait hook fires only on contention, not just on entering replay.
    let backends = table.index2_registry().all_backends().await;
    let backend = &backends[0];
    let vector = backend.as_any().downcast_ref::<VectorBackend>().unwrap();
    let (idx, predecessor) =
        shamir_index::append_ticket(backend.clone(), table.info_store(), &[], &[kept])
            .await
            .unwrap()
            .unwrap();
    let (signal, parked) = tokio::sync::oneshot::channel();
    vector.arm_promote_turn_wait_hook_for_test(signal);
    let owned = repo.clone();
    let drain = tokio::spawn(async move { owned.drainer().drain_step(&owned.core).await });
    within("orphan turn", parked).await.unwrap();
    let gate = repo.tx_gate().await.unwrap();
    assert!(!gate.is_orphaned_post_wal(version));
    assert!(gate.durable_watermark() >= version);
    assert_eq!(chunks(&table).await, 2);
    assert!(within("newer direct delete", table.delete(gone))
        .await
        .unwrap());

    let other = repo.get_table("b").await.unwrap();
    let (mut tx, pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    other
        .insert_tx(&other_row(&other, 7).await, Some(&mut tx))
        .await
        .unwrap();
    let next = within("unrelated orphan", panic_post_wal(&repo, &hook, tx)).await;
    drop(pin);
    within("unrelated replay", repo.drainer().drain_all(&repo.core))
        .await
        .unwrap();
    assert!(gate.durable_watermark() >= next);
    assert!(!drain.is_finished());
    drop(other);
    drop(gate);
    assert_eq!(vector.applied_prefix(), idx);
    predecessor
        .promote(&[], &[kept], version - 1)
        .await
        .unwrap();
    backend.mark_delta_applied(idx);
    drop(predecessor);
    assert_eq!(within("resume orphan", drain).await.unwrap().unwrap(), 1);
    assert_eq!(vector.applied_prefix(), idx + 3);
    drop(backends);
    assert!(table.mvcc_store_ref().unwrap().version_of(gone.as_bytes()) > version);
    // A late graph-only delete older than the orphan must not erase its survivor.
    table.index2_registry().all_backends().await[0]
        .apply_staged_vector_batch(&[], &[kept], version - 1)
        .await
        .unwrap();
    assert_eq!(hits(&table).await, vec![kept]);
    assert_eq!(chunks(&table).await, 3);
    drop(table);
    repo.shutdown_clean(Duration::from_secs(30)).await.unwrap();
    repo.stop_journal_writer_for_test().await.unwrap();
    repo.close_for_reopen().await;
    let reopened = open(&path).await;
    let table = reopened.get_table("a").await.unwrap();
    assert_eq!(hits(&table).await, vec![kept]);
}
