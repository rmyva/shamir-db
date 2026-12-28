use std::sync::{Arc, LazyLock};

use scc::TreeIndex;
use shamir_collections::THasher;
use shamir_db::engine::table::InternerReadView;

/// Global decode cache shared across ALL bridge tasks (all connections, all
/// repos). Keyed by the repository instance, commit version and change index.
///
/// Caches `(Arc<[u8]>, Arc<InternerReadView>)`:
/// - `Arc<[u8]>` is the raw msgpack-encoded record bytes (zero-decode on
///   cache hit — the `RecordView` lens reads fields on demand directly
///   from these bytes without materialising an `InnerValue` tree).
/// - `Arc<InternerReadView>` is a shared READ-ONLY handle to the table's
///   interner dictionary, guaranteed populated before insertion (see
///   `ShamirDb::get_table_interner_read_view`); callers resolve filter
///   field paths synchronously through its read accessors (S5c-X F1,
///   Round 6: the raw `Arc<OnceCell<Interner>>` no longer crosses the
///   engine boundary).
///
/// Value decoding (`RecordRef` resolution or `InnerValue` construction)
/// only happens when the event passes the filter and must be delivered,
/// eliminating the decode + alloc on rejected events.
///
/// The cache exploits the fact that `tokio::sync::broadcast` delivers
/// `Arc<ChangelogEvent>` to every subscriber: N bridges receiving the same
/// event each see the same msgpack bytes — the first bridge pays the
/// interner lookup; the rest share the cached result.
static GLOBAL: LazyLock<DecodeCache> = LazyLock::new(DecodeCache::new);

/// Key shape: `(repo_instance, commit_version, change_index)`: versions count
/// per repository, so eviction is a `remove_range` inside one repository, not
/// a full-map scan. Migrated from `DashMap` (O(1) get, O(N) eviction) to
/// `scc::TreeIndex` (O(log N) get, O(evicted + log N) eviction) — see
/// Stage 2 of the hidden-O(N) sweep (`docs/dev-artifacts/perf/hidden-on-sweep-stage0.md`).
///
/// `repo_instance` is `RepoWriteDomain::token`, unique per repository instance
/// in the process. Distinct databases each own a repo named `"main"` whose
/// commit versions overlap; a hash of names could hand one database's record
/// bytes to a subscriber of another, the token cannot.
type CacheKey = (u64, u64, usize);

/// Inner tuple cached in the decode table: raw msgpack bytes + populated
/// read-only interner view.
pub(crate) type CachedRecordBytes = (Arc<[u8]>, Arc<InternerReadView>);

/// Cached value: raw msgpack bytes + populated read-only interner view.
pub(crate) type CachedBytes = Arc<Option<CachedRecordBytes>>;

pub(crate) struct DecodeCache {
    inner: TreeIndex<CacheKey, CachedBytes>,
    /// Per repository instance: versions up to this one are evicted.
    evicted_up_to: scc::HashMap<u64, u64, THasher>,
}

impl DecodeCache {
    fn new() -> Self {
        Self {
            inner: TreeIndex::new(),
            evicted_up_to: scc::HashMap::with_hasher(THasher::default()),
        }
    }
}

/// Try to get a cached decode result of one repository instance.
pub(crate) fn cache_get(
    repo_instance: u64,
    commit_version: u64,
    change_idx: usize,
) -> Option<CachedBytes> {
    let key = (repo_instance, commit_version, change_idx);
    GLOBAL.inner.peek_with(&key, |_, v| Arc::clone(v))
}

/// Insert a decode result and return a shared reference.
/// Benign race: if two bridges both insert, the first one wins (TreeIndex
/// is insert-once at a key) — bytes are deterministic so either is correct.
pub(crate) fn cache_insert(
    repo_instance: u64,
    commit_version: u64,
    change_idx: usize,
    value: Option<CachedRecordBytes>,
) -> CachedBytes {
    let key = (repo_instance, commit_version, change_idx);
    let arc = Arc::new(value);
    // Refill guard (B10-2): the mark entry lock is held while inserting, so
    // the insert is serialized with eviction — either it lands before the
    // range removal (and is evicted with the rest) or it sees the raised
    // mark and is dropped. Without this, a slow subscriber replaying history
    // below the mark would park evicted entries in the cache with no later
    // eviction reaching them.
    let mark = GLOBAL.evicted_up_to.entry_sync(repo_instance).or_insert(0);
    if commit_version > *mark.get() {
        // Insert-once semantics on TreeIndex: if the key already exists, the
        // returned Err carries (key, value). The first writer wins; subsequent
        // identical inserts succeed at the user-observable layer because the
        // first one's bytes are deterministic-equal to ours.
        let _ = GLOBAL.inner.insert_sync(key, Arc::clone(&arc));
    }
    drop(mark);
    arc
}

/// Evict one repository instance's entries with `commit_version <= up_to`.
/// O(evicted + log N). Best-effort: a call that does not raise the
/// repository's mark is a no-op.
pub(crate) fn cache_evict_up_to(repo_instance: u64, up_to: u64) {
    // The mark entry lock spans the removal (B10-2): a concurrent insert
    // cannot slip a version <= the raised mark in between the mark raise and
    // the range removal, so no evicted version is ever parked.
    let mut mark = GLOBAL.evicted_up_to.entry_sync(repo_instance).or_insert(0);
    if up_to <= *mark.get() {
        return;
    }
    *mark.get_mut() = up_to;
    let lo = (repo_instance, 0, 0);
    let hi = (repo_instance, up_to, usize::MAX);
    GLOBAL.inner.remove_range_sync(lo..=hi);
}

/// Remove every entry of one repository instance and its eviction mark
/// (B10-1): the last active bridge of the instance is gone, so its record
/// bytes and interner views must not outlive it in the process-global cache.
pub(crate) fn cache_purge(repo_instance: u64) {
    let lo = (repo_instance, 0, 0);
    let hi = (repo_instance, u64::MAX, usize::MAX);
    GLOBAL.inner.remove_range_sync(lo..=hi);
    GLOBAL.evicted_up_to.remove_sync(&repo_instance);
}
