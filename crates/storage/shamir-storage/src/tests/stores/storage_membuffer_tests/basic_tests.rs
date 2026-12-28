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
    let cfg = MemBufferConfig {
        max_bytes: 30,
        max_entries: 1_000_000,
        ttl_ms: None,
        flush_interval_ms: 600_000,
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

    buffered.flush().await.unwrap();
    assert_eq!(
        inner_store.get(k1.clone()).await.unwrap().as_ref(),
        b"first"
    );
    assert_eq!(
        inner_store.get(k2.clone()).await.unwrap().as_ref(),
        b"second"
    );

    let v1 = buffered.get(k1.clone()).await.unwrap();
    let v2 = buffered.get(k2.clone()).await.unwrap();
    buffered.run_pending_cache_tasks().await;
    let resident = buffered.cache_bytes();
    assert!(
        resident > 0 && resident <= 30,
        "byte cap not enforced on the resident cache: cache_bytes={resident}"
    );
    assert_eq!(buffered.get(k1).await.unwrap(), v1);
    assert_eq!(buffered.get(k2).await.unwrap(), v2);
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

    // #2703 (rust-intel D1): dirty entries never enter the cache, so mere
    // reachability cannot distinguish a working byte cap from no cap at
    // all. Flush first, then WARM the cache with reads: ten entries of
    // key + 48-byte value weigh far above the 256 cap and far below the
    // default budget. After maintenance the resident weight must be
    // non-zero and within the cap.
    buffered.flush().await.unwrap();
    assert!(
        buffered.is_dirty_empty(),
        "dirty must be drained before reads"
    );
    let value = Bytes::from_static(b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    for k in &keys {
        assert_eq!(buffered.get(k.clone()).await.unwrap(), value);
    }
    buffered.run_pending_cache_tasks().await;
    let resident = buffered.cache_bytes();
    assert!(
        resident > 0 && resident <= 256,
        "byte cap not enforced: cache_bytes={resident}"
    );
    for k in &keys {
        assert_eq!(buffered.get(k.clone()).await.unwrap(), value);
    }
}

#[tokio::test]
async fn ttl_eviction_drops_old_entries() {
    // #2704 (rust-intel D1): the flusher test above already covers dirty
    // propagation; this test must observe TTL eviction OF THE CACHE, not a
    // background write. Two stores, same writes and reads: the no-TTL
    // control proves the fills populate the cache; the TTL=0 store must
    // end empty after maintenance. moka treats a TTL of zero as immediate
    // expiry, so no sleeps are needed.
    let mut cfg = MemBufferConfig {
        max_bytes: 64 * 1024,
        max_entries: 100,
        ttl_ms: None,
        flush_interval_ms: 60_000,
        flush_batch_size: 16,
    };
    let repo_a = InMemoryRepo::new();
    let no_ttl = Arc::new(MemBufferStore::new(
        repo_a.store_get("t").await.unwrap(),
        cfg.clone(),
    ));
    let k1 = no_ttl.insert(Bytes::from_static(b"a")).await.unwrap();
    let k2 = no_ttl.insert(Bytes::from_static(b"b")).await.unwrap();
    no_ttl.flush().await.unwrap();
    let _ = no_ttl.get(k1.clone()).await.unwrap();
    let _ = no_ttl.get(k2.clone()).await.unwrap();
    no_ttl.run_pending_cache_tasks().await;
    assert!(
        no_ttl.cache_bytes() > 0,
        "control: clean fills must populate the no-TTL cache"
    );
    assert_eq!(no_ttl.get(k1).await.unwrap(), Bytes::from_static(b"a"));

    // Same traffic into a TTL=0 cache: every entry is expired by the next
    // maintenance pass, while the records stay readable from the backing.
    cfg.ttl_ms = Some(0);
    let repo_b = InMemoryRepo::new();
    let ttl = Arc::new(MemBufferStore::new(
        repo_b.store_get("t").await.unwrap(),
        cfg,
    ));
    let k1 = ttl.insert(Bytes::from_static(b"a")).await.unwrap();
    let k2 = ttl.insert(Bytes::from_static(b"b")).await.unwrap();
    ttl.flush().await.unwrap();
    let _ = ttl.get(k1.clone()).await.unwrap();
    let _ = ttl.get(k2.clone()).await.unwrap();
    ttl.run_pending_cache_tasks().await;
    assert_eq!(
        ttl.cache_bytes(),
        0,
        "TTL eviction must drop cached entries"
    );
    assert_eq!(ttl.get(k1).await.unwrap(), Bytes::from_static(b"a"));
    assert_eq!(ttl.get(k2).await.unwrap(), Bytes::from_static(b"b"));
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

    let value = Bytes::from_static(b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    let mut keys = Vec::new();
    for _ in 0..16u8 {
        keys.push(buffered.insert(value.clone()).await.unwrap());
    }
    // Flush so dirty is empty; subsequent reads come from cache or inner.
    buffered.flush().await.unwrap();
    assert!(
        buffered.is_dirty_empty(),
        "dirty must be drained before reads"
    );

    // #2703 (rust-intel D1): warm the OLD cache with reads before the swap,
    // so the shrink actually has resident weight to evict (16 entries of
    // 16-byte key + 48-byte value = 1024 weight). Without the warm-up the
    // post-swap assertion is satisfied by an empty cache even if the
    // resize is a no-op.
    for k in &keys {
        assert_eq!(buffered.get(k.clone()).await.unwrap(), value);
    }
    buffered.run_pending_cache_tasks().await;
    let before = buffered.cache_bytes();
    assert!(
        before > 128,
        "resident weight must exceed the new cap: {before}"
    );

    let smaller = MemBufferConfig {
        max_bytes: 128,
        max_entries: 1_000_000,
        ttl_ms: None,
        flush_interval_ms: 60_000,
        flush_batch_size: 16,
    };
    buffered.apply_config(&smaller).await.unwrap();

    // Re-read the same set into the rebuilt cache and require a NON-ZERO
    // weight within the new cap: zero would satisfy a no-op resize, so it
    // must fail.
    for k in &keys {
        assert_eq!(buffered.get(k.clone()).await.unwrap(), value);
    }
    buffered.run_pending_cache_tasks().await;
    let after = buffered.cache_bytes();
    assert!(
        after > 0 && after <= 128,
        "new cap not honoured after resize: cache_bytes={after}"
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
