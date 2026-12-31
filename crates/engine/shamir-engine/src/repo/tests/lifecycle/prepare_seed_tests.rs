use std::sync::Arc;
use std::time::Duration;

use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_storage::types::{RecordKey, Repo};
use shamir_tx::changefeed::{encode_gap_marker, gap_marker_key};
use shamir_tx::IsolationLevel;
use shamir_types::types::value::InnerValue;

use crate::repo::prepare_seed::prepare_seed;
use crate::repo::{BoxRepo, RenamePersistOutcome, RepoInstance};
use crate::table::TableConfig;

#[tokio::test]
async fn certified_through_above_visibility_refuses_seed_without_erasing_gap() {
    let backing = Arc::new(InMemoryRepo::new());
    let journal = backing.store_get("__changelog__").await.unwrap();
    let gap = encode_gap_marker((1, 10));
    journal
        .set(gap_marker_key().into(), gap.clone())
        .await
        .unwrap();
    let repo = RepoInstance::new("main".into(), BoxRepo::InMemory(backing), vec![]);
    assert_eq!(repo.consistent_version().await.unwrap(), 0);
    assert_eq!(repo.certified_gap_interval().await.unwrap(), Some((1, 10)));
    assert!(prepare_seed(&repo)
        .await
        .unwrap_err()
        .to_string()
        .contains("gap"));
    assert_eq!(journal.get(gap_marker_key().into()).await.unwrap(), gap);
}

#[tokio::test]
async fn corrupt_history_key_is_not_silently_skipped() {
    let backing = Arc::new(InMemoryRepo::new());
    let repo = RepoInstance::new(
        "main".into(),
        BoxRepo::InMemory(backing),
        vec![TableConfig::new("rows")],
    );
    let table = repo.get_table("rows").await.unwrap();
    let mvcc = table.mvcc_store().unwrap();
    mvcc.history_store()
        .set(RecordKey::from_slice(b"invalid-key"), vec![0x80].into())
        .await
        .unwrap();
    assert!(prepare_seed(&repo)
        .await
        .unwrap_err()
        .to_string()
        .contains("history key"));
}

/// The time of a commit of several rows carries their number behind the millis.
#[tokio::test]
async fn a_commit_of_two_rows_can_be_seeded() {
    let repo = RepoInstance::new(
        "main".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        vec![TableConfig::new("rows")],
    );
    let table = repo.get_table("rows").await.unwrap();
    let (mut tx, snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    for name in ["a", "b"] {
        table
            .insert_tx(&InnerValue::Str(name.into()), Some(&mut tx))
            .await
            .unwrap();
    }
    let committed = repo.commit_tx(tx).await.unwrap().commit_version;
    drop(snapshot);
    assert_eq!(prepare_seed(&repo).await.unwrap(), committed);
}

#[tokio::test]
async fn a_torn_commit_time_is_refused() {
    let repo = RepoInstance::new(
        "main".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        vec![TableConfig::new("rows")],
    );
    let table = repo.get_table("rows").await.unwrap();
    table
        .mvcc_store()
        .unwrap()
        .history_store()
        .set(RecordKey::from_slice(&[0; 9]), vec![1; 5].into())
        .await
        .unwrap();
    assert!(prepare_seed(&repo)
        .await
        .unwrap_err()
        .to_string()
        .contains("history timestamp"));
}

#[tokio::test]
async fn seed_refuses_while_table_rename_in_doubt() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let backing = Arc::new(InMemoryRepo::new());
        let repo = RepoInstance::new(
            "main".into(),
            BoxRepo::InMemory(backing),
            vec![TableConfig::new("a")],
        );
        assert!(matches!(
            repo.rename_table_stores_with("a", "b", |_| async {
                RenamePersistOutcome::InDoubt(DbError::Storage("uncertain".into()))
            })
            .await,
            Err(DbError::Conflict(_))
        ));
        assert!(repo.has_rename_in_doubt());
        let error = prepare_seed(&repo).await.unwrap_err();
        assert!(
            matches!(error, DbError::Conflict(ref msg) if msg == "seed refused: table rename in doubt")
        );
    })
    .await
    .expect("test timed out");
}
