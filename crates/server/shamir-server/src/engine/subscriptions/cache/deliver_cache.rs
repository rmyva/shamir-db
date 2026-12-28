use std::sync::{Arc, LazyLock};

use scc::TreeIndex;
use shamir_collections::THasher;

/// Global deliver-data cache shared across ALL bridge tasks.
///
/// For `DeliverMode::Records` and `DeliverMode::Keys` the serialised payload
/// depends on the change, the ordinal of the subscriber's source that names
/// its table, and the mode. Subscribers that agree on all of them share one
/// `Arc<Vec<u8>>`. Read rights are not part of the key: they are checked
/// before every delivery and never change the bytes.
///
/// Key: `(repo_instance, commit_version, change_index, mode, source_ordinal)`:
/// versions count per repository, so eviction is a `remove_range` inside one
/// repository, not a full-map scan. `repo_instance` is `RepoWriteDomain::token`, unique per
/// repository instance in the process: not a hash of names, so no two
/// databases can share an entry.
/// Mode: bit 0 is Records (0) or Keys (1), bit 1 that incarnations are named.
static GLOBAL: LazyLock<DeliverCache> = LazyLock::new(DeliverCache::new);

type CacheKey = (u64, u64, usize, u8, u64);

pub(crate) struct DeliverCache {
    inner: TreeIndex<CacheKey, Arc<Vec<u8>>>,
    /// Per repository instance: versions up to this one are evicted.
    evicted_up_to: scc::HashMap<u64, u64, THasher>,
}

impl DeliverCache {
    fn new() -> Self {
        Self {
            inner: TreeIndex::new(),
            evicted_up_to: scc::HashMap::with_hasher(THasher::default()),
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
        repo_instance,
        commit_version,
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
        repo_instance,
        commit_version,
        change_idx,
        mode,
        source_ordinal,
    );
    let arc = Arc::new(data);
    // Refill guard (B10-2): see `decode_cache::cache_insert` — serialized
    // with eviction so a replay of history below the mark cannot park an
    // evicted payload in the cache again.
    let mark = GLOBAL.evicted_up_to.entry_sync(repo_instance).or_insert(0);
    if commit_version > *mark.get() {
        let _ = GLOBAL.inner.insert_sync(key, Arc::clone(&arc));
    }
    drop(mark);
    arc
}

/// Evict one repository instance's entries with `commit_version <= up_to`.
/// O(evicted + log N).
pub(crate) fn deliver_cache_evict_up_to(repo_instance: u64, up_to: u64) {
    // The mark entry lock spans the removal (B10-2): see
    // `decode_cache::cache_evict_up_to`.
    let mut mark = GLOBAL.evicted_up_to.entry_sync(repo_instance).or_insert(0);
    if up_to <= *mark.get() {
        return;
    }
    *mark.get_mut() = up_to;
    let lo = (repo_instance, 0, 0, 0, 0);
    let hi = (repo_instance, up_to, usize::MAX, u8::MAX, u64::MAX);
    GLOBAL.inner.remove_range_sync(lo..=hi);
}

/// Remove every entry of one repository instance and its eviction mark
/// (B10-1): the last active bridge of the instance is gone, so its payloads
/// must not outlive it in the process-global cache.
pub(crate) fn deliver_cache_purge(repo_instance: u64) {
    let lo = (repo_instance, 0, 0, 0, 0);
    let hi = (repo_instance, u64::MAX, usize::MAX, u8::MAX, u64::MAX);
    GLOBAL.inner.remove_range_sync(lo..=hi);
    GLOBAL.evicted_up_to.remove_sync(&repo_instance);
}
