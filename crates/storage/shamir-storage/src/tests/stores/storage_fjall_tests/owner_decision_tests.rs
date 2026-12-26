use super::worker::WorkerSettings;
use super::*;
use crate::error::DbError;
use crate::types::{AtomicCommitOutcome, KvOp, RecordKey, Repo, Store};
use bytes::Bytes;
use fjall::{Database, KeyspaceCreateOptions};
use std::io;
use std::sync::atomic::Ordering;
use std::sync::Arc;

#[tokio::test]
async fn rv_storage_cc5c79ba_names_use_utf8_byte_boundaries_without_filtering() {
    let dir = tempfile::tempdir().unwrap();
    let repo = FjallRepo::new(dir.path()).unwrap();
    let valid = [
        "x".repeat(255),
        format!("{}é", "x".repeat(253)),
        "punct /\\:#?💖".to_string(),
    ];
    for name in &valid {
        let store = repo.store_get(name).await.unwrap();
        store
            .set(RecordKey::from_slice(b"key"), Bytes::from_static(b"value"))
            .await
            .unwrap();
        assert_eq!(
            store.get(RecordKey::from_slice(b"key")).await.unwrap(),
            Bytes::from_static(b"value")
        );
    }
    let invalid = [
        String::new(),
        "x".repeat(256),
        format!("{}é", "x".repeat(254)),
    ];
    let before = repo.stores_list().await.unwrap();
    for name in &invalid {
        assert!(matches!(
            repo.store_get(name).await,
            Err(DbError::Validation(_))
        ));
        assert!(matches!(
            repo.store_delete(name).await,
            Err(DbError::Validation(_))
        ));
        let mut batch = repo.begin_atomic_batch().await.unwrap();
        batch
            .set(
                "staged-valid",
                RecordKey::from_slice(b"key"),
                Bytes::from_static(b"value"),
            )
            .unwrap();
        assert!(matches!(
            batch.set(name, RecordKey::from_slice(b"key"), Bytes::new()),
            Err(DbError::Validation(_))
        ));
        assert!(matches!(
            batch.delete(name, RecordKey::from_slice(b"key")),
            Err(DbError::Validation(_))
        ));
        drop(batch);
        let empty = repo.begin_atomic_batch().await.unwrap();
        assert!(matches!(
            empty.commit().await,
            Ok(AtomicCommitOutcome::Committed)
        ));
    }
    let after = repo.stores_list().await.unwrap();
    assert_eq!(before.len(), after.len());
    for name in &before {
        assert!(after.contains(name));
    }
    for name in &valid {
        assert!(repo.store_delete(name).await.unwrap());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rv_storage_0a9e3a41_spawn_failure_preserves_source_and_is_retried() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::builder(dir.path()).open().unwrap());
    let keyspace = db
        .keyspace("worker-failure", KeyspaceCreateOptions::default)
        .unwrap();
    let settings = WorkerSettings::default();
    settings.probe.fail_spawns.store(2, Ordering::SeqCst);
    let store = FjallStore {
        keyspace,
        db,
        worker: std::sync::OnceLock::new(),
        worker_settings: settings.clone(),
    };
    let key = RecordKey::from_slice(b"not-written");
    let (insert, transact) = tokio::join!(
        store.insert(Bytes::from_static(b"value")),
        store.transact(vec![KvOp::Set(key.clone(), Bytes::from_static(b"value"))]),
    );
    for err in [insert.unwrap_err(), transact.unwrap_err()] {
        let DbError::Io(err) = err else {
            panic!("expected Io error")
        };
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        let wrapper = err.get_ref().unwrap();
        let original = wrapper
            .source()
            .unwrap()
            .downcast_ref::<io::Error>()
            .unwrap();
        assert_eq!(original.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(original.to_string(), "injected spawn failure");
    }
    store.insert(Bytes::from_static(b"later")).await.unwrap();
    assert_eq!(settings.probe.threads.borrow().started, 1);
    // The refused jobs were answered, not left for the next thread.
    assert!(matches!(store.get(key).await, Err(DbError::NotFound(_))));
}

#[test]
fn rv_storage_0a9e3a41_concurrent_first_use_spawns_one_worker() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::builder(dir.path()).open().unwrap());
    let keyspace = db
        .keyspace("worker-success", KeyspaceCreateOptions::default)
        .unwrap();
    let settings = WorkerSettings::default();
    let store = FjallStore {
        keyspace,
        db,
        worker: std::sync::OnceLock::new(),
        worker_settings: settings.clone(),
    };
    let barrier = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                barrier.wait();
                futures::executor::block_on(store.insert(Bytes::from_static(b"v"))).unwrap();
            });
        }
    });
    assert_eq!(settings.probe.threads.borrow().started, 1);
}

#[test]
fn rv_storage_cc5c79ba_commit_preflights_all_names_before_resolution() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::builder(dir.path()).open().unwrap());
    let existing = db
        .keyspace("existing", KeyspaceCreateOptions::default)
        .unwrap();
    existing.insert(b"key", b"old").unwrap();
    let key = RecordKey::from_slice(b"key");
    let ops = vec![
        (
            "would-create".to_string(),
            KvOp::Set(key.clone(), Bytes::from_static(b"new")),
        ),
        (
            "existing".to_string(),
            KvOp::Set(key.clone(), Bytes::from_static(b"new")),
        ),
        ("x".repeat(256), KvOp::Remove(key)),
    ];
    assert!(matches!(
        exec_atomic_commit(&db, ops),
        Err(DbError::Validation(_))
    ));
    assert!(!db.keyspace_exists("would-create"));
    assert_eq!(existing.get(b"key").unwrap().unwrap().as_ref(), b"old");
}
