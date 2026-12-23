//! A commit future dropped while the commit is still queued, before the commit
//! driver takes over, releases the transaction's Level-3 record locks.

use std::sync::Arc;
use std::time::Duration;

use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_tx::IsolationLevel;
use shamir_types::types::value::InnerValue;

use crate::repo::{BoxRepo, RepoInstance};
use crate::table::TableConfig;

/// The closed admission gate queues the commit; the drop is the disconnect.
#[tokio::test]
async fn pessimistic_lock_released_when_queued_commit_is_dropped() {
    let repo = RepoInstance::new(
        "dropped_commit".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        vec![TableConfig::new("t")],
    );
    let tbl = repo.get_table("t").await.unwrap();
    let rid = tbl.insert(&InnerValue::Str("seed".into())).await.unwrap();

    let (mut tx1, _g1) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    tbl.update_tx(rid, &InnerValue::Str("v1".into()), Some(&mut tx1))
        .await
        .unwrap();

    let admission = Arc::clone(repo.core().commit_admission());
    let closed = admission.begin_close().expect("close the gate");
    {
        let mut commit = Box::pin(repo.commit_tx(tx1));
        assert!(
            futures::poll!(commit.as_mut()).is_pending(),
            "the commit must queue at the closed gate"
        );
    }

    let (tx2, _g2) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    let read = tokio::time::timeout(Duration::from_secs(30), tbl.read_one_tx(rid, Some(&tx2)))
        .await
        .expect("LOCK LEAK: the dropped commit still holds the row lock")
        .unwrap();
    assert!(
        matches!(read, InnerValue::Str(ref s) if s == "seed"),
        "the dropped commit must publish nothing, got {read:?}"
    );
    drop(closed);
}
