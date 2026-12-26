//! Data journaled for a table never reaches another table that takes its name:
//! the drainer, recovery and a commit racing a drop.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_tx::IsolationLevel;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use shamir_wal::{WalDurability, WalEntryV2, WalEventHeader, WalOpV2};
use tokio::sync::Notify;

use crate::db_instance::db_instance::DbInstance;
use crate::repo::{repo_token, BoxRepo, BoxRepoFactory, RepoConfig, RepoInstance};
use crate::table::{table_token_for, TableConfig, TableManager};
use crate::tx::pre_commit::{
    PostPrelockPreMaterializeHook, TEST_POST_PRELOCK_PRE_MATERIALIZE_HOOK,
};

fn repo_with_table() -> RepoInstance {
    RepoInstance::new(
        "test".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        vec![TableConfig::new("t").with_new_store_id()],
    )
}

async fn create_again(repo: &RepoInstance, name: &str) -> TableManager {
    let permit = repo.write_domain().admit().await.unwrap();
    repo.remove_table(name, &permit);
    repo.add_table(TableConfig::new(name).with_new_store_id(), &permit);
    drop(permit);
    repo.get_table(name).await.unwrap()
}

/// A journal entry putting `value` into "t", tagged with `incarnation` as the
/// commit pipeline tags it; `None` is the shape a version 4 entry decodes to.
fn put_entry(
    repo: &RepoInstance,
    version: u64,
    rid: RecordId,
    value: &str,
    incarnation: Option<RecordId>,
) -> WalEntryV2 {
    let token = table_token_for("t");
    let mut ops = vec![WalOpV2::Put {
        table_id_interned: token,
        rid,
        body: InnerValue::Str(value.into()).to_bytes().unwrap(),
    }];
    if let Some(incarnation) = incarnation {
        ops.push(WalOpV2::TableIncarnation {
            table_id_interned: token,
            incarnation,
        });
    }
    WalEntryV2::new(version, repo_token(repo.name()), ops).with_commit_version(version)
}

#[tokio::test]
async fn the_drainer_does_not_move_a_dropped_tables_rows_into_its_successor() {
    let repo = repo_with_table();
    let old = repo.get_table("t").await.unwrap();
    let hold = repo.drainer().test_replaying_lock().await;

    let (mut tx, _snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let rid = old
        .insert_tx(&InnerValue::Str("old".into()), Some(&mut tx))
        .await
        .unwrap();
    repo.commit_tx(tx).await.unwrap();
    let new = create_again(&repo, "t").await;

    drop(hold);
    repo.drainer().drain_all(&repo.core).await.unwrap();

    assert!(new.get(rid).await.is_err(), "the new table got an old row");
}

/// A table without a store id leaves entries that name no incarnation.
#[tokio::test]
async fn the_drainer_keeps_rows_of_a_table_without_an_id_out_of_its_successor() {
    let repo = RepoInstance::new(
        "test".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        vec![TableConfig::new("t")],
    );
    let old = repo.get_table("t").await.unwrap();
    let hold = repo.drainer().test_replaying_lock().await;
    let (mut tx, _snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let rid = old
        .insert_tx(&InnerValue::Str("old".into()), Some(&mut tx))
        .await
        .unwrap();
    repo.commit_tx(tx).await.unwrap();
    let new = create_again(&repo, "t").await;
    let (mut tx, _snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let kept = new
        .insert_tx(&InnerValue::Str("new".into()), Some(&mut tx))
        .await
        .unwrap();
    repo.commit_tx(tx).await.unwrap();

    drop(hold);
    repo.drainer().drain_all(&repo.core).await.unwrap();

    assert!(new.get(rid).await.is_err(), "the new table got an old row");
    assert!(new.get(kept).await.is_ok());
}

#[tokio::test]
async fn recovery_skips_a_replaced_tables_ops_and_keeps_untagged_entries() {
    let repo = repo_with_table();
    let dropped = repo.table_config("t").unwrap().store_id.unwrap();
    let new = create_again(&repo, "t").await;
    let tagged = RecordId([1; 16]);
    let untagged = RecordId([2; 16]);

    let wal = repo.repo_wal().await.unwrap();
    for entry in [
        put_entry(&repo, 1, tagged, "dropped", Some(dropped)),
        put_entry(&repo, 2, untagged, "name only", None),
    ] {
        wal.begin_grouped(&entry, WalDurability::Buffered)
            .await
            .unwrap();
    }
    assert_eq!(repo.recover_v2_inflight().await.unwrap(), 2);

    assert!(
        new.get(tagged).await.is_err(),
        "the new table got an old row"
    );
    assert_eq!(
        new.get(untagged).await.unwrap(),
        InnerValue::Str("name only".into())
    );
}

/// A read as of a time after a restart depends on it.
#[tokio::test]
async fn a_replayed_commit_keeps_its_commit_time() {
    let repo = repo_with_table();
    let table = repo.get_table("t").await.unwrap();
    let incarnation = repo.table_config("t").unwrap().store_id;
    let entry = put_entry(&repo, 1, RecordId([4; 16]), "row", incarnation).with_event_header(
        WalEventHeader {
            repo: "test".into(),
            actor: Default::default(),
            tx_id: 1,
            timestamp_ns: 5_000_000_000,
            table_names: Vec::new(),
            extra_changes: Vec::new(),
        },
    );
    crate::tx::replay_v2_entry(&entry, &repo.core)
        .await
        .unwrap();

    let mvcc = table.mvcc_store().unwrap();
    assert_eq!(mvcc.version_at_or_before_ts(4_999).await.unwrap(), None);
    assert_eq!(mvcc.version_at_or_before_ts(5_000).await.unwrap(), Some(1));
}

#[tokio::test]
async fn a_table_created_under_a_renamed_name_receives_no_old_entries() {
    let repo = repo_with_table();
    repo.get_table("t").await.unwrap();
    let renamed = repo.table_config("t").unwrap().store_id.unwrap();
    assert!(repo.rename_table_stores("t", "u").await.unwrap());
    let new = create_again(&repo, "t").await;
    let rid = RecordId([3; 16]);

    let entry = put_entry(&repo, 1, rid, "before rename", Some(renamed));
    crate::tx::replay_v2_entry(&entry, &repo.core)
        .await
        .unwrap();

    assert!(new.get(rid).await.is_err(), "the new table got an old row");
}

#[tokio::test]
async fn a_drop_waits_for_the_commit_that_passed_its_table_check() {
    let db = DbInstance::new();
    db.add_repo(
        RepoConfig::new("main", BoxRepoFactory::in_memory())
            .add_table(TableConfig::new("t").with_new_store_id()),
    )
    .await
    .unwrap();
    let repo = db.get_repo("main").unwrap();
    let old = repo.get_table("t").await.unwrap();

    // nextest isolates this global per test process.
    let hook = Arc::new(PostPrelockPreMaterializeHook {
        reached: AtomicUsize::new(0),
        resume: Notify::new(),
        armed: AtomicBool::new(true),
    });
    TEST_POST_PRELOCK_PRE_MATERIALIZE_HOOK
        .set(Arc::clone(&hook))
        .expect("hook installed once per test process");

    let (mut tx, _snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let rid = old
        .insert_tx(&InnerValue::Str("old".into()), Some(&mut tx))
        .await
        .unwrap();
    let committer = repo.clone();
    let commit = tokio::spawn(async move { committer.commit_tx(tx).await });
    while hook.reached.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }

    let ddl_db = db.clone();
    let mut recreate = tokio::spawn(async move {
        assert!(ddl_db.drop_table("main", "t").await.unwrap());
        ddl_db
            .create_table_checked_with_config("main", TableConfig::new("t").with_new_store_id())
            .await
            .unwrap();
        ddl_db.get_table("main", "t").await.unwrap()
    });
    // With the drain the drop cannot finish while the commit is parked; without
    // it the drop and re-create finish here and the commit lands in the new table.
    let early = tokio::time::timeout(Duration::from_secs(2), &mut recreate).await;
    hook.resume.notify_one();
    commit.await.unwrap().unwrap();
    let new = match early {
        Ok(joined) => joined.unwrap(),
        Err(_) => recreate.await.unwrap(),
    };

    assert!(
        new.get(rid).await.is_err(),
        "the commit wrote into the new table"
    );
}
