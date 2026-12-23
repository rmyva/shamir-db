use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use scc::TreeIndex;

/// Global deliver-data cache shared across ALL bridge tasks.
///
/// For `DeliverMode::Records` and `DeliverMode::Keys` the serialised payload
/// depends on the change, the ordinal of the subscriber's source that names
/// its table, and the mode. Subscribers that agree on all of them share one
/// `Arc<Vec<u8>>`. Read rights are not part of the key: they are checked
/// before every delivery and never change the bytes.
///
/// Key: `(commit_version, repo_instance, change_index, mode, source_ordinal)`.
/// **CV-first** so eviction is a `remove_range` over the leading u64, not a
/// full-map scan. `repo_instance` is `RepoWriteDomain::token`, unique per
/// repository instance in the process: not a hash of names, so no two
/// databases can share an entry.
/// Mode: bit 0 is Records (0) or Keys (1), bit 1 that incarnations are named.
static GLOBAL: LazyLock<DeliverCache> = LazyLock::new(DeliverCache::new);

type CacheKey = (u64, u64, usize, u8, u64);

pub(crate) struct DeliverCache {
    inner: TreeIndex<CacheKey, Arc<Vec<u8>>>,
    evicted_up_to: AtomicU64,
}

impl DeliverCache {
    fn new() -> Self {
        Self {
            inner: TreeIndex::new(),
            evicted_up_to: AtomicU64::new(0),
        }
    }
}

/// Try to get a cached deliver payload.
pub(crate) fn deliver_cache_get(
    repo_instance: u64,
    commit_version: u64,
    change_idx: usize,
    mode: u8,
    source_ordinal: u64,
) -> Option<Arc<Vec<u8>>> {
    let key = (
        commit_version,
        repo_instance,
        change_idx,
        mode,
        source_ordinal,
    );
    GLOBAL.inner.peek_with(&key, |_, v| Arc::clone(v))
}

/// Insert a deliver payload and return a shared reference.
/// Benign race on duplicate key: TreeIndex's insert-once semantics keep
/// the first writer's bytes; cached payloads are deterministic so either
/// is correct from the user's view.
pub(crate) fn deliver_cache_insert(
    repo_instance: u64,
    commit_version: u64,
    change_idx: usize,
    mode: u8,
    source_ordinal: u64,
    data: Vec<u8>,
) -> Arc<Vec<u8>> {
    let key = (
        commit_version,
        repo_instance,
        change_idx,
        mode,
        source_ordinal,
    );
    let arc = Arc::new(data);
    let _ = GLOBAL.inner.insert_sync(key, Arc::clone(&arc));
    arc
}

/// Evict entries with `commit_version <= up_to`. O(evicted + log N).
pub(crate) fn deliver_cache_evict_up_to(up_to: u64) {
    let prev = GLOBAL.evicted_up_to.load(Ordering::Relaxed);
    if up_to <= prev {
        return;
    }
    if GLOBAL
        .evicted_up_to
        .compare_exchange(prev, up_to, Ordering::Relaxed, Ordering::Relaxed)
        .is_ok()
    {
        let hi = (up_to, u64::MAX, usize::MAX, u8::MAX, u64::MAX);
        GLOBAL.inner.remove_range_sync(..=hi);
    }
}
