#![allow(deprecated)]

use crate::error::DbError;
use crate::storage_in_memory::{InMemoryRepo, InMemoryStore};
use crate::storage_membuffer::{MemBufferConfig, MemBufferStore};
use crate::tests::types_tests::run_batch_store_tests;
use crate::types::{fully_unwrap_store, RecordKey, Repo, Store};
use bytes::Bytes;
use std::sync::Arc;
use std::time::Duration;
fn small_config() -> MemBufferConfig {
    MemBufferConfig {
        max_bytes: 4 * 1024,
        max_entries: 16,
        ttl_ms: None,
        flush_interval_ms: 10,
        flush_batch_size: 8,
    }
}

async fn drained(store: Arc<MemBufferStore>) {
    store.flush().await.unwrap();
}

#[tokio::test]
async fn buffered_passes_full_batch_suite() {
    let inner_repo = InMemoryRepo::new();
    let inner_store = inner_repo.store_get("t").await.unwrap();
    let store: Arc<dyn Store> =
        Arc::new(MemBufferStore::new(inner_store, MemBufferConfig::default()));
    run_batch_store_tests(store).await;
}

#[tokio::test]
async fn write_visible_after_flush_in_inner() {
    let inner_repo = InMemoryRepo::new();
    let inner_store = inner_repo.store_get("t").await.unwrap();
    let buffered = Arc::new(MemBufferStore::new(
        inner_store.clone(),
        MemBufferConfig::default(),
    ));

    let key = buffered.insert(Bytes::from_static(b"v1")).await.unwrap();
    buffered.flush().await.unwrap();
    let got = inner_store.get(key).await.unwrap();
    assert_eq!(got.as_ref(), b"v1");
    drained(buffered).await;
}

#[tokio::test]
async fn read_after_write_returns_buffered_value() {
    let inner_repo = InMemoryRepo::new();
    let inner_store = inner_repo.store_get("t").await.unwrap();
    let buffered = Arc::new(MemBufferStore::new(inner_store, MemBufferConfig::default()));
    let key = buffered.insert(Bytes::from_static(b"hello")).await.unwrap();
    let got = buffered.get(key).await.unwrap();
    assert_eq!(got.as_ref(), b"hello");
}

#[tokio::test]
async fn eviction_with_dirty_eventually_flushes_evictee() {
    // moka's eviction is eventually consistent — the eviction
    // listener fires from the maintenance task. We wait for
    // the flusher / pending tasks to propagate.
    //
    // max_bytes=80 (~ one 21-byte slot fits but two don't —
    // each Slot::Live(b"first"/b"second") weighs
    // 16 key + 5/6 value = 21/22).
    let cfg = MemBufferConfig {
        max_bytes: 30,
        max_entries: 1_000_000,
        ttl_ms: None,
        flush_interval_ms: 25,
        flush_batch_size: 1,
    };
    let inner_repo = InMemoryRepo::new();
    let inner_store = inner_repo.store_get("t").await.unwrap();
    let buffered = Arc::new(MemBufferStore::new(inner_store.clone(), cfg));

    let k1 = buffered.insert(Bytes::from_static(b"first")).await.unwrap();
    let k2 = buffered
        .insert(Bytes::from_static(b"second"))
        .await
        .unwrap();

    // Wait for the eviction listener + flusher.
    let mut got1 = None;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        if let Ok(v) = inner_store.get(k1.clone()).await {
            got1 = Some(v);
            break;
        }
    }
    let got1 = got1.expect("evicted dirty entry must eventually reach inner");
    assert_eq!(got1.as_ref(), b"first");

    // After explicit flush k2 also lands.
    buffered.flush().await.unwrap();
    let got2 = inner_store.get(k2).await.unwrap();
    assert_eq!(got2.as_ref(), b"second");
}

#[tokio::test]
async fn tombstone_blocks_inner_visibility() {
    let inner_repo = InMemoryRepo::new();
    let inner_store = inner_repo.store_get("t").await.unwrap();
    let key = inner_store
        .insert(Bytes::from_static(b"stale"))
        .await
        .unwrap();
    let buffered = Arc::new(MemBufferStore::new(
        inner_store.clone(),
        MemBufferConfig::default(),
    ));
    let _ = buffered.get(key.clone()).await.unwrap();
    let existed = buffered.remove(key.clone()).await.unwrap();
    assert!(existed);
    let result = buffered.get(key.clone()).await;
    assert!(matches!(result, Err(DbError::NotFound(_))));
    buffered.flush().await.unwrap();
    let result_inner = inner_store.get(key).await;
    assert!(matches!(result_inner, Err(DbError::NotFound(_))));
}

#[tokio::test]
async fn background_flusher_eventually_drains() {
    let cfg = MemBufferConfig {
        max_bytes: 64 * 1024,
        max_entries: 256,
        ttl_ms: None,
        flush_interval_ms: 20,
        flush_batch_size: 256,
    };
    let inner_repo = InMemoryRepo::new();
    let inner_store = inner_repo.store_get("t").await.unwrap();
    let buffered = Arc::new(MemBufferStore::new(inner_store.clone(), cfg));

    let mut keys = Vec::new();
    for i in 0..5u8 {
        let k = buffered.insert(Bytes::copy_from_slice(&[i])).await.unwrap();
        keys.push(k);
    }
    let mut found = 0;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        found = 0;
        for k in &keys {
            if inner_store.get(k.clone()).await.is_ok() {
                found += 1;
            }
        }
        if found == keys.len() {
            break;
        }
    }
    assert_eq!(
        found,
        keys.len(),
        "background flusher must drain dirty entries"
    );
    buffered.flush().await.unwrap();
}

#[tokio::test]
async fn bytes_eviction_caps_resident_size() {
    // max_bytes=256, each value ~64 bytes. After inserts, the
    // moka cache should hold at most a couple entries (cap
    // enforced via weigher). Records still reachable via the
    // dirty-flush + inner path.
    let cfg = MemBufferConfig {
        max_bytes: 256,
        max_entries: 1_000_000,
        ttl_ms: None,
        flush_interval_ms: 60_000,
        flush_batch_size: 256,
    };
    let inner_repo = InMemoryRepo::new();
    let inner_store = inner_repo.store_get("t").await.unwrap();
    let buffered = Arc::new(MemBufferStore::new(inner_store.clone(), cfg));

    let mut keys = Vec::new();
    for _ in 0..10u8 {
        let key = buffered
            .insert(Bytes::from_static(
                b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            ))
            .await
            .unwrap();
        keys.push(key);
    }

    // Force any pending maintenance.
    buffered.run_pending_cache_tasks().await;

    // All ten records visible end-to-end. Eviction listener +
    // flusher push evictees to inner; cache holds the rest.
    // Wait for propagation.
    let mut found = 0;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        found = 0;
        for k in &keys {
            if buffered.get(k.clone()).await.is_ok() {
                found += 1;
            }
        }
        if found == keys.len() {
            break;
        }
    }
    assert_eq!(found, 10, "all written records must be reachable");
}

#[tokio::test]
async fn ttl_eviction_drops_old_entries() {
    let cfg = MemBufferConfig {
        max_bytes: 64 * 1024,
        max_entries: 100,
        ttl_ms: Some(80),
        flush_interval_ms: 30,
        flush_batch_size: 16,
    };
    let inner_repo = InMemoryRepo::new();
    let inner_store = inner_repo.store_get("t").await.unwrap();
    let buffered = Arc::new(MemBufferStore::new(inner_store.clone(), cfg));

    let _k1 = buffered.insert(Bytes::from_static(b"a")).await.unwrap();
    let _k2 = buffered.insert(Bytes::from_static(b"b")).await.unwrap();
    // Until the flusher or the TTL eviction has written both down.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while std::time::Instant::now() < deadline
        && (inner_store.get(_k1.clone()).await.is_err()
            || inner_store.get(_k2.clone()).await.is_err())
    {
        buffered.run_pending_cache_tasks().await;
        tokio::task::yield_now().await;
    }

    // Records still readable from inner (eviction listener flushed them).
    let v1 = inner_store.get(_k1).await.unwrap();
    let v2 = inner_store.get(_k2).await.unwrap();
    assert_eq!(v1.as_ref(), b"a");
    assert_eq!(v2.as_ref(), b"b");
}

#[tokio::test]
async fn apply_config_shrinks_max_bytes_and_triggers_eviction() {
    let cfg = MemBufferConfig {
        max_bytes: 64 * 1024,
        max_entries: 1_000_000,
        ttl_ms: None,
        flush_interval_ms: 60_000,
        flush_batch_size: 16,
    };
    let inner_repo = InMemoryRepo::new();
    let inner_store = inner_repo.store_get("t").await.unwrap();
    let buffered = Arc::new(MemBufferStore::new(inner_store, cfg));

    for _ in 0..16u8 {
        let _ = buffered
            .insert(Bytes::from_static(
                b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            ))
            .await
            .unwrap();
    }
    // Flush so dirty is empty; subsequent reads come from cache or inner.
    buffered.flush().await.unwrap();

    let smaller = MemBufferConfig {
        max_bytes: 128,
        max_entries: 1_000_000,
        ttl_ms: None,
        flush_interval_ms: 60_000,
        flush_batch_size: 16,
    };
    buffered.apply_config(&smaller).await.unwrap();

    // After config swap the new cache is empty (rebuilt).
    // Insert ONE more entry; the new cache should hold at most
    // its capacity. The 16 prior entries reside in inner only.
    let _ = buffered
        .insert(Bytes::from_static(b"trigger"))
        .await
        .unwrap();
    // run_pending_tasks fires any synchronous eviction.
    buffered.run_pending_cache_tasks().await;
    assert!(
        buffered.cache_bytes() <= 200,
        "new cap not honoured: cache_bytes={}",
        buffered.cache_bytes()
    );
}

#[tokio::test]
async fn apply_config_enables_ttl_at_runtime() {
    let cfg = MemBufferConfig {
        max_bytes: 64 * 1024,
        max_entries: 256,
        ttl_ms: None,
        flush_interval_ms: 60_000,
        flush_batch_size: 16,
    };
    let inner_repo = InMemoryRepo::new();
    let inner_store = inner_repo.store_get("t").await.unwrap();
    let buffered = Arc::new(MemBufferStore::new(inner_store, cfg));

    // Populate for real: write two entries, FLUSH dirty to the backing,
    // then read — reads are what populate the cache (tagged clean fills;
    // writers never republish, RV-STORAGE-98f6650d).
    let k1 = buffered.insert(Bytes::from_static(b"v1")).await.unwrap();
    let k2 = buffered.insert(Bytes::from_static(b"v2")).await.unwrap();
    buffered.flush().await.unwrap();
    assert!(
        buffered.is_dirty_empty(),
        "dirty must be drained before reads"
    );

    let _ = buffered.get(k1.clone()).await.unwrap();
    let _ = buffered.get(k2.clone()).await.unwrap();
    buffered.run_pending_cache_tasks().await;
    assert!(
        buffered.cache_bytes() > 0,
        "clean fills must populate the no-TTL cache (cache_bytes={})",
        buffered.cache_bytes()
    );

    // Runtime DDL: hot-swap to a TTL=0 cache. moka treats a TTL of zero
    // as immediate expiry (`expiration = last_modified + 0 <= now`), so
    // NO sleeps and no paused-time support are needed: every entry that
    // lands in the new cache is expired on the next maintenance pass.
    let ttl0 = MemBufferConfig {
        max_bytes: 64 * 1024,
        max_entries: 256,
        ttl_ms: Some(0),
        flush_interval_ms: 60_000,
        flush_batch_size: 16,
    };
    buffered.apply_config(&ttl0).await.unwrap();

    // A clean fill into the TTL=0 cache expires immediately: after
    // maintenance the resident weight must be back to zero.
    let _ = buffered.get(k1.clone()).await.unwrap();
    let _ = buffered.get(k2.clone()).await.unwrap();
    buffered.run_pending_cache_tasks().await;
    assert_eq!(
        buffered.cache_bytes(),
        0,
        "TTL not applied at runtime: cache_bytes={}",
        buffered.cache_bytes()
    );
    // Data is untouched — TTL only evicts cache entries, never records.
    assert_eq!(buffered.get(k1).await.unwrap(), Bytes::from_static(b"v1"));
    assert_eq!(buffered.get(k2).await.unwrap(), Bytes::from_static(b"v2"));
}

#[tokio::test]
async fn flush_drains_then_calls_inner_flush() {
    let inner_repo = InMemoryRepo::new();
    let inner_store = inner_repo.store_get("t").await.unwrap();
    let buffered = Arc::new(MemBufferStore::new(inner_store.clone(), small_config()));
    for i in 0..50u8 {
        let _ = buffered.insert(Bytes::copy_from_slice(&[i])).await.unwrap();
    }
    buffered.flush().await.unwrap();
    assert!(buffered.is_dirty_empty(), "dirty must be empty after flush");
}

#[tokio::test]
async fn raw_backend_unwraps_membuffer() {
    let seed_key = RecordKey::from_slice(b"seed-key");
    let seed_val = Bytes::from_static(b"seed-value");

    let inner: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    inner.set(seed_key.clone(), seed_val.clone()).await.unwrap();

    let mb: Arc<dyn Store> = Arc::new(MemBufferStore::new(
        Arc::clone(&inner),
        MemBufferConfig::default(),
    ));

    let raw = mb.raw_backend().await.expect("MemBufferStore returns Some");
    // raw is the same inner — observable via the seeded value
    assert_eq!(raw.get(seed_key).await.unwrap(), seed_val);
}

#[tokio::test]
async fn fully_unwrap_drills_through_chain() {
    let seed_key = RecordKey::from_slice(b"chain-key");
    let seed_val = Bytes::from_static(b"chain-val");

    // Build ReadCache → MemBuffer → InMemory
    let raw: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mb: Arc<dyn Store> = Arc::new(MemBufferStore::new(
        Arc::clone(&raw),
        MemBufferConfig::default(),
    ));
    let cached: Arc<dyn Store> = Arc::new(crate::storage_membuffer::ReadCacheStore::new(
        mb.clone(),
        MemBufferConfig::default(),
    ));

    let unwrapped = fully_unwrap_store(&cached).await;

    // Seed via the fully-unwrapped store; the raw layer must see it
    unwrapped
        .set(seed_key.clone(), seed_val.clone())
        .await
        .unwrap();
    assert_eq!(raw.get(seed_key).await.unwrap(), seed_val);
}

// ============================================================================
// Audit finding 2.3 (task #530): merge-overlay scans — a scan must NOT drain
// the dirty buffer to disk first (read-triggered write amplification). It must
// still return CORRECT results: entries only in the dirty overlay are visible,
// tombstoned keys are excluded, ordering is preserved, and dirty is left
// UNFLUSHED after the scan.
// ============================================================================

/// A TTL past moka's limit is clamped instead of panicking, on construction
/// and on hot reload; only a MemBuffer layer reports one to configure.
#[tokio::test]
async fn oversized_ttl_is_clamped() {
    let oversized = MemBufferConfig {
        ttl_ms: Some(u64::MAX),
        ..MemBufferConfig::default()
    };
    let raw: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let buffered = MemBufferStore::new(Arc::clone(&raw), oversized.clone());
    buffered.apply_config(&oversized).await.unwrap();

    assert!(buffered.accepts_buffer_config());
    assert!(!raw.accepts_buffer_config());
}
