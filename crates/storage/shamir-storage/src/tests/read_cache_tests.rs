//! `ReadCacheStore`: reads are cached, writes are never delayed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::FutureExt;
use tokio::sync::{Mutex, Notify};

use crate::error::DbResult;
use crate::storage_in_memory::InMemoryStore;
use crate::storage_membuffer::{MemBufferConfig, ReadCacheBudget, ReadCacheStore};
use crate::types::{KvOp, RecordKey, RecordStream, Store};

fn views() -> (Arc<dyn Store>, ReadCacheStore) {
    let backing: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let view = ReadCacheStore::new(Arc::clone(&backing), MemBufferConfig::default());
    (backing, view)
}

fn key(i: usize) -> RecordKey {
    RecordKey::from_slice(format!("key-{i}").as_bytes())
}

#[tokio::test]
async fn every_write_is_in_the_backing_store_when_it_returns() {
    let (backing, view) = views();
    let items: Vec<_> = (0..1_000)
        .map(|i| (key(i), Bytes::from_static(b"v")))
        .collect();
    view.set_many(items).await.unwrap();
    view.set(key(1_000), Bytes::from_static(b"v"))
        .await
        .unwrap();

    let keys: Vec<_> = (0..=1_000).map(key).collect();
    let held = backing.get_many(keys).await.unwrap();
    assert!(held.iter().all(Option::is_some));
}

#[tokio::test]
async fn a_cached_value_is_not_served_after_a_write_through_the_view() {
    let (_backing, view) = views();
    view.set(key(1), Bytes::from_static(b"old")).await.unwrap();
    assert_eq!(view.get(key(1)).await.unwrap(), Bytes::from_static(b"old"));

    view.transact(vec![KvOp::Set(key(1), Bytes::from_static(b"new"))])
        .await
        .unwrap();
    assert_eq!(view.get(key(1)).await.unwrap(), Bytes::from_static(b"new"));

    view.remove(key(1)).await.unwrap();
    assert!(view.get(key(1)).await.is_err());

    // The cached "absent" answer goes too.
    view.set(key(1), Bytes::from_static(b"again"))
        .await
        .unwrap();
    assert_eq!(
        view.get(key(1)).await.unwrap(),
        Bytes::from_static(b"again")
    );
}

/// A backing store whose `set` can be held, and which notes the task it ran on.
#[derive(Default)]
struct HeldStore {
    inner: InMemoryStore,
    hold: AtomicBool,
    release: Notify,
    wrote_on: Mutex<Option<tokio::task::Id>>,
}

#[async_trait]
impl Store for HeldStore {
    async fn insert(&self, value: Bytes) -> DbResult<RecordKey> {
        self.inner.insert(value).await
    }

    async fn set(&self, key: RecordKey, value: Bytes) -> DbResult<bool> {
        *self.wrote_on.lock().await = tokio::task::try_id();
        if self.hold.load(Ordering::Acquire) {
            self.release.notified().await;
        }
        self.inner.set(key, value).await
    }

    async fn get(&self, key: RecordKey) -> DbResult<Bytes> {
        self.inner.get(key).await
    }

    async fn remove(&self, key: RecordKey) -> DbResult<bool> {
        self.inner.remove(key).await
    }

    fn iter_stream(&self, batch_size: usize) -> RecordStream {
        self.inner.iter_stream(batch_size)
    }

    fn scan_prefix_stream(&self, prefix: Bytes, batch_size: usize) -> RecordStream {
        self.inner.scan_prefix_stream(prefix, batch_size)
    }
}

fn held_view() -> (Arc<HeldStore>, Arc<ReadCacheStore>) {
    let backing = Arc::new(HeldStore::default());
    let shared: Arc<dyn Store> = backing.clone();
    let view = ReadCacheStore::new(shared, MemBufferConfig::default());
    (backing, Arc::new(view))
}

#[tokio::test]
async fn a_write_costs_no_task_of_its_own() {
    let (backing, view) = held_view();
    let caller = tokio::spawn(async move { view.set(key(1), Bytes::from_static(b"v")).await });
    let id = caller.id();
    caller.await.unwrap().unwrap();
    assert_eq!(*backing.wrote_on.lock().await, Some(id));
}

#[tokio::test]
async fn a_dropped_caller_does_not_end_the_write_or_its_epoch() {
    let (backing, view) = held_view();
    view.set(key(1), Bytes::from_static(b"old")).await.unwrap();
    assert_eq!(view.get(key(1)).await.unwrap(), Bytes::from_static(b"old"));

    backing.hold.store(true, Ordering::Release);
    // Polled once, up to the held backing write, then dropped.
    assert!(view
        .set(key(1), Bytes::from_static(b"new"))
        .now_or_never()
        .is_none());

    // The epoch is still open: the key is read from the backing store.
    backing
        .inner
        .set(key(1), Bytes::from_static(b"past the view"))
        .await
        .unwrap();
    assert_eq!(
        view.get(key(1)).await.unwrap(),
        Bytes::from_static(b"past the view")
    );

    backing.release.notify_one();
    for _ in 0..1_000 {
        if view.get(key(1)).await.unwrap() == Bytes::from_static(b"new") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    panic!("the abandoned write never landed");
}

const CEILING: usize = 64 * 1024;

/// A view under `budget` holding `keys` rows, none read yet.
async fn budgeted_view(
    budget: &Arc<ReadCacheBudget>,
    keys: usize,
) -> (Arc<dyn Store>, ReadCacheStore) {
    let backing: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    // Each entry counts for about 1 KiB.
    let config = MemBufferConfig {
        max_bytes: 1024 * 1024,
        max_entries: 1_000,
        ..MemBufferConfig::default()
    };
    let view = ReadCacheStore::with_budget(Arc::clone(&backing), config, budget);
    for i in 0..keys {
        view.set(key(i), Bytes::from_static(b"old")).await.unwrap();
    }
    (backing, view)
}

async fn read_all(view: &ReadCacheStore, keys: usize, budget: &ReadCacheBudget) {
    for i in 0..keys {
        view.get(key(i)).await.unwrap();
        assert!(budget.held_bytes() <= CEILING, "the ceiling was passed");
    }
}

/// How many of the keys are still answered from the cache.
async fn cached(backing: &Arc<dyn Store>, view: &ReadCacheStore, keys: usize) -> usize {
    for i in 0..keys {
        backing
            .set(key(i), Bytes::from_static(b"new"))
            .await
            .unwrap();
    }
    let mut hits = 0;
    for i in 0..keys {
        if view.get(key(i)).await.unwrap() == Bytes::from_static(b"old") {
            hits += 1;
        }
    }
    hits
}

#[tokio::test]
async fn one_ceiling_holds_and_an_idle_cache_gives_way_to_a_busy_one() {
    let budget = ReadCacheBudget::new(CEILING);
    let (idle_backing, idle) = budgeted_view(&budget, 20).await;
    let (busy_backing, busy) = budgeted_view(&budget, 200).await;
    read_all(&idle, 20, &budget).await;
    for _ in 0..4 {
        read_all(&busy, 200, &budget).await;
        budget.reclaim().await;
    }
    read_all(&busy, 200, &budget).await;

    assert_eq!(cached(&idle_backing, &idle, 20).await, 0);
    assert!(cached(&busy_backing, &busy, 200).await > 0);
}

#[tokio::test]
async fn a_ceiling_of_zero_turns_caching_off() {
    let budget = ReadCacheBudget::new(0);
    let (backing, view) = budgeted_view(&budget, 5).await;
    read_all(&view, 5, &budget).await;
    assert_eq!(budget.held_bytes(), 0);
    assert_eq!(cached(&backing, &view, 5).await, 0);
}

#[tokio::test]
async fn a_dropped_view_returns_its_share() {
    let budget = ReadCacheBudget::new(CEILING);
    let (_backing, view) = budgeted_view(&budget, 20).await;
    read_all(&view, 20, &budget).await;
    assert!(budget.held_bytes() > 0);
    drop(view);
    assert_eq!(budget.held_bytes(), 0);
}

/// Entries a cache evicts or refuses on its own leave the shared total too.
#[tokio::test]
async fn the_total_follows_what_a_cache_evicts_itself() {
    let budget = ReadCacheBudget::new(1024 * 1024);
    let backing: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let config = MemBufferConfig {
        max_bytes: 10 * 1024,
        max_entries: 10,
        ..MemBufferConfig::default()
    };
    let view = ReadCacheStore::with_budget(backing, config, &budget);
    for i in 0..200 {
        view.set(key(i), Bytes::from_static(b"v")).await.unwrap();
        view.get(key(i)).await.unwrap();
    }
    // Far under the ceiling: this only runs the cache's maintenance.
    budget.reclaim().await;
    budget.reclaim().await;
    assert!(budget.held_bytes() <= 10 * 1024, "{}", budget.held_bytes());
}
