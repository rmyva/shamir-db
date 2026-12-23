//! A rename copies a table only after every commit the journal holds for it is
//! applied: a commit that is in the journal is never lost by the copy.

use std::sync::atomic::Ordering;
use std::time::Duration;

use shamir_storage::error::DbError;
use shamir_tx::IsolationLevel;
use shamir_types::types::value::InnerValue;

use crate::repo::RenamePersistOutcome;
use crate::tx::materialize::TEST_PRE_MATERIALIZE_REPO;
use crate::tx::tests::drain::orphans::post_wal_orphan_ordering_tests::{fixture, panic_post_wal};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rename_waits_for_a_commit_journalled_but_not_applied() {
    let (repo, hook) = fixture("rename_in_flight").await;
    TEST_PRE_MATERIALIZE_REPO
        .set(repo.name().to_owned())
        .unwrap();
    let source = repo.get_table("a").await.unwrap();
    let (mut tx, snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let rid = source
        .insert_tx(&InnerValue::Str("in flight".into()), Some(&mut tx))
        .await
        .unwrap();
    hook.armed.store(true, Ordering::Release);
    let owned = repo.clone();
    let commit = tokio::spawn(async move { owned.commit_tx(tx).await });
    hook.reached.notified().await;

    let rename =
        repo.rename_table_stores_with("a", "c", |_| async { RenamePersistOutcome::Committed });
    tokio::pin!(rename);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut rename)
            .await
            .is_err(),
        "the rename does not pass a commit that is not applied"
    );
    hook.resume.notify_one();
    assert!(rename.await.unwrap());
    commit.await.unwrap().unwrap();
    drop(snapshot);

    let renamed = repo.get_table("c").await.unwrap();
    assert_eq!(
        renamed.get(rid).await.unwrap(),
        InnerValue::Str("in flight".into())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rename_refuses_while_a_journalled_commit_awaits_replay() {
    let (repo, hook) = fixture("rename_orphan").await;
    TEST_PRE_MATERIALIZE_REPO
        .set(repo.name().to_owned())
        .unwrap();
    let source = repo.get_table("a").await.unwrap();
    let (mut tx, snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let rid = source
        .insert_tx(&InnerValue::Str("orphan".into()), Some(&mut tx))
        .await
        .unwrap();
    panic_post_wal(&repo, &hook, tx).await;
    drop(snapshot);

    let refused = repo
        .rename_table_stores_with("a", "c", |_| async { RenamePersistOutcome::Committed })
        .await;
    assert!(matches!(refused, Err(DbError::Conflict(_))), "{refused:?}");
    repo.drainer().drain_all(&repo.core).await.unwrap();
    assert!(repo
        .rename_table_stores_with("a", "c", |_| async { RenamePersistOutcome::Committed })
        .await
        .unwrap());

    let renamed = repo.get_table("c").await.unwrap();
    assert_eq!(
        renamed.get(rid).await.unwrap(),
        InnerValue::Str("orphan".into())
    );
}
