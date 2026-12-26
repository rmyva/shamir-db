#![allow(deprecated)]

use crate::durable_dir::{fail_next_sync_of, synced_under};
use crate::storage_fjall::FjallRepo;
use crate::tests::types_tests::{collect_stream, run_batch_store_tests};
use crate::types::{KvOp, RecordKey, Repo, Store};
use bytes::Bytes;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use std::fs;
use std::sync::Arc;
use tokio::time::{sleep, Duration};

async fn run_store_tests(store: Arc<dyn Store>) {
    // Test insert and get
    let value1 = InnerValue::Str("hello".to_string());
    let key1 = store.insert(value1.to_bytes().unwrap()).await.unwrap();
    let retrieved_bytes = store.get(key1.clone()).await.unwrap();
    assert_eq!(InnerValue::from_bytes(retrieved_bytes).unwrap(), value1);

    // Test set (update)
    sleep(Duration::from_micros(50)).await;
    let value2 = InnerValue::Str("world".to_string());
    let created = store
        .set(key1.clone(), value2.to_bytes().unwrap())
        .await
        .unwrap();
    assert!(!created); // Should be false, as it's an update
    let retrieved_bytes2 = store.get(key1.clone()).await.unwrap();
    assert_eq!(InnerValue::from_bytes(retrieved_bytes2).unwrap(), value2);

    // Test set (create)
    let id2 = RecordId::new();
    let key2 = RecordKey::from_slice(id2.as_bytes());
    let value3 = InnerValue::Int(123);
    let created2 = store
        .set(key2.clone(), value3.to_bytes().unwrap())
        .await
        .unwrap();
    assert!(created2); // Should be true, as it's a new record
    let retrieved_bytes3 = store.get(key2.clone()).await.unwrap();
    assert_eq!(InnerValue::from_bytes(retrieved_bytes3).unwrap(), value3);

    // Test iter
    let value4 = InnerValue::Bool(true);
    let _key3 = store.insert(value4.to_bytes().unwrap()).await.unwrap();
    let all_records = collect_stream(store.iter_stream(1000)).await.unwrap();
    assert_eq!(all_records.len(), 3);
    assert!(all_records.iter().any(|(k, _)| *k == key1));
    assert!(all_records
        .iter()
        .any(|(_, bytes)| InnerValue::from_bytes(bytes.clone()).unwrap() == value4));

    // Test remove
    assert!(store.remove(key1.clone()).await.unwrap());
    assert!(store.get(key1.clone()).await.is_err());
    assert!(!store.remove(key1).await.unwrap()); // Already removed

    let all_records_after_remove = collect_stream(store.iter_stream(1000)).await.unwrap();
    assert_eq!(all_records_after_remove.len(), 2);
}

/// Symmetric coverage for the flag-free fast-path methods (task #613):
/// `set_no_flag` / `remove_no_flag` must actually write/delete data —
/// verified through a subsequent `get`, not just "doesn't panic".
#[tokio::test]
async fn test_fjall_set_remove_no_flag() {
    let path = "./test_data/fjall_set_remove_no_flag";
    if std::path::Path::new(path).exists() {
        fs::remove_dir_all(path).unwrap();
    }
    let repo = FjallRepo::new(path).unwrap();
    let store = repo.store_get("test_table").await.unwrap();

    // set_no_flag: create a new key.
    let id1 = RecordId::new();
    let key1 = RecordKey::from_slice(id1.as_bytes());
    let value1 = InnerValue::Str("hello".to_string());
    store
        .set_no_flag(key1.clone(), value1.to_bytes().unwrap())
        .await
        .unwrap();
    let retrieved1 = store.get(key1.clone()).await.unwrap();
    assert_eq!(InnerValue::from_bytes(retrieved1).unwrap(), value1);

    // set_no_flag: update the same key.
    let value2 = InnerValue::Str("world".to_string());
    store
        .set_no_flag(key1.clone(), value2.to_bytes().unwrap())
        .await
        .unwrap();
    let retrieved2 = store.get(key1.clone()).await.unwrap();
    assert_eq!(InnerValue::from_bytes(retrieved2).unwrap(), value2);

    // remove_no_flag: delete an existing key.
    store.remove_no_flag(key1.clone()).await.unwrap();
    assert!(store.get(key1.clone()).await.is_err());

    // remove_no_flag: delete a non-existing key — must not error.
    store.remove_no_flag(key1).await.unwrap();
}

#[tokio::test]
async fn rv_storage_995fd07d_submit_failures_are_reported() {
    let closed = crate::storage_fjall::write_worker_test_seam::submit_closed()
        .await
        .unwrap_err();
    assert!(closed.to_string().contains("channel closed"));
    let dropped = crate::storage_fjall::write_worker_test_seam::submit_dropped_reply()
        .await
        .unwrap_err();
    assert!(dropped.to_string().contains("dropped reply"));
}

#[tokio::test]
async fn test_fjall_repo_basic() {
    let path = "./test_data/fjall_repo_basic";
    if std::path::Path::new(path).exists() {
        fs::remove_dir_all(path).unwrap();
    }

    let repo = FjallRepo::new(path).unwrap();
    let store = repo.store_get("test_table").await.unwrap();

    run_store_tests(store).await;

    assert!(repo.store_delete("test_table").await.unwrap());
}

#[tokio::test]
async fn test_fjall_batch_ops() {
    let path = "./test_data/fjall_batch_ops";
    if std::path::Path::new(path).exists() {
        fs::remove_dir_all(path).unwrap();
    }
    let repo = FjallRepo::new(path).unwrap();
    let store = repo.store_get("batch").await.unwrap();
    run_batch_store_tests(store).await;
}

/// Fjall transact test -- verifies all ops applied atomically via
/// one `OwnedWriteBatch::commit`.
///
/// fjall's `Keyspace::get()` reads from the current LSM state
/// without snapshot isolation across multiple calls, so we only
/// verify final state here (write atomicity).
#[tokio::test]
async fn test_fjall_transact_atomic() {
    let path = "./test_data/fjall_transact";
    if std::path::Path::new(path).exists() {
        fs::remove_dir_all(path).unwrap();
    }
    let repo = FjallRepo::new(path).unwrap();
    let store = repo.store_get("transact_test").await.unwrap();

    // Seed
    let k1: RecordKey = Bytes::from_static(b"k1").into();
    let k2: RecordKey = Bytes::from_static(b"k2").into();
    let k3: RecordKey = Bytes::from_static(b"k3").into();
    store
        .set(k1.clone(), Bytes::from_static(b"old1"))
        .await
        .unwrap();
    store
        .set(k2.clone(), Bytes::from_static(b"old2"))
        .await
        .unwrap();
    store
        .set(k3.clone(), Bytes::from_static(b"to_remove"))
        .await
        .unwrap();

    // Mixed transact: update k1, update k2, remove k3
    store
        .transact(vec![
            KvOp::Set(k1.clone(), Bytes::from_static(b"new1")),
            KvOp::Set(k2.clone(), Bytes::from_static(b"new2")),
            KvOp::Remove(k3.clone()),
        ])
        .await
        .unwrap();

    assert_eq!(store.get(k1).await.unwrap().as_ref(), b"new1");
    assert_eq!(store.get(k2).await.unwrap().as_ref(), b"new2");
    assert!(store.get(k3).await.is_err(), "k3 should be removed");

    fs::remove_dir_all(path).ok();
}

#[tokio::test]
async fn test_fjall_repo_list_and_delete_stores() {
    let path = "./test_data/fjall_repo_list";
    if std::path::Path::new(path).exists() {
        fs::remove_dir_all(path).unwrap();
    }

    let repo = FjallRepo::new(path).unwrap();

    let _ = repo.store_get("table1").await.unwrap();
    let _ = repo.store_get("table2").await.unwrap();
    let _ = repo.store_get("table3").await.unwrap();

    let mut tables = repo.stores_list().await.unwrap();
    tables.sort(); // Order is not guaranteed
    assert_eq!(tables, vec!["table1", "table2", "table3"]);

    assert!(repo.store_delete("table2").await.unwrap());

    let mut tables_after_delete = repo.stores_list().await.unwrap();
    tables_after_delete.sort();
    assert_eq!(tables_after_delete, vec!["table1", "table3"]);
}

/// Regression: a deleted key that lands on a batch boundary (cursor)
/// must NOT cause the stream to silently drop all subsequent records.
#[tokio::test]
async fn test_fjall_deleted_cursor_no_truncation() {
    let path = "./test_data/fjall_deleted_cursor";
    if std::path::Path::new(path).exists() {
        fs::remove_dir_all(path).unwrap();
    }

    let repo = FjallRepo::new(path).unwrap();
    let store = repo.store_get("test_table").await.unwrap();

    // Insert four keys with deterministic ordering
    for i in 1..=4 {
        let key: RecordKey = Bytes::from(format!("k{i}")).into();
        let val = Bytes::from(format!("v{i}"));
        store.set(key, val).await.unwrap();
    }

    // Delete k2 — this key would be the batch-1 cursor with batch_size=2
    store
        .remove(Bytes::from_static(b"k2").into())
        .await
        .unwrap();

    // Drain with batch_size=2.  Without the exclusive-bound fix the
    // stream would end after k1 because the cursor (k2) is gone and
    // the exact-match skip consumed the whole iterator.
    let all = collect_stream(store.iter_stream(2)).await.unwrap();

    let mut keys: Vec<&[u8]> = all.iter().map(|(k, _)| k.as_ref()).collect();
    keys.sort();

    assert_eq!(
        keys,
        vec![&b"k1"[..], &b"k3"[..], &b"k4"[..]],
        "deleted cursor must not truncate the tail"
    );

    fs::remove_dir_all(path).ok();
}

/// A new keyspace folder is synced before the call returns, on every path that
/// creates one; an existing one costs nothing.
#[tokio::test]
async fn a_new_keyspace_folder_is_synced_and_an_existing_one_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let keyspaces = path.join("keyspaces");
    let syncs = || {
        synced_under(&keyspaces)
            .iter()
            .filter(|sync| sync.dir == keyspaces)
            .count()
    };

    let repo = FjallRepo::new(&path).unwrap();
    assert_eq!(syncs(), 1, "the folder of fjall's own keyspace");

    repo.store_get("a").await.unwrap();
    assert_eq!(syncs(), 2);
    repo.store_get("a").await.unwrap();
    repo.store_get_existing("a").await.unwrap();
    assert_eq!(syncs(), 2);

    let mut batch = repo.begin_atomic_batch().await.unwrap();
    batch
        .set("b", RecordKey::from_slice(b"k"), Bytes::from_static(b"v"))
        .unwrap();
    batch.commit().await.unwrap();
    assert_eq!(syncs(), 3);

    repo.store_delete("a").await.unwrap();
    repo.store_get("a").await.unwrap();
    assert_eq!(syncs(), 4, "a recreated keyspace has a new folder");
}

#[tokio::test]
async fn a_failed_keyspace_sync_is_returned_and_retried() {
    let dir = tempfile::tempdir().unwrap();
    let keyspaces = dir.path().join("keyspaces");
    let repo = FjallRepo::new(dir.path()).unwrap();

    fail_next_sync_of(&keyspaces);
    assert!(repo.store_get("a").await.is_err());

    let before = synced_under(&keyspaces).len();
    repo.store_get("a").await.unwrap();
    assert_eq!(synced_under(&keyspaces).len(), before + 1);
}
