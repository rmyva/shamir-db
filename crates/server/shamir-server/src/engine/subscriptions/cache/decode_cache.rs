use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use scc::TreeIndex;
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

/// Key shape: `(commit_version, repo_instance, change_index)`. **CV-first**
/// so eviction is a `remove_range` over the leading u64, not a full-map
/// scan. Migrated from `DashMap` (O(1) get, O(N) eviction) to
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
    evicted_up_to: AtomicU64,
}

impl DecodeCache {
    fn new() -> Self {
        Self {
            inner: TreeIndex::new(),
            evicted_up_to: AtomicU64::new(0),
        }
    }
}

/// Try to get a cached decode result of one repository instance.
pub(crate) fn cache_get(
    repo_instance: u64,
    commit_version: u64,
    change_idx: usize,
) -> Option<CachedBytes> {
    let key = (commit_version, repo_instance, change_idx);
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
    let key = (commit_version, repo_instance, change_idx);
    let arc = Arc::new(value);
    // Insert-once semantics on TreeIndex: if the key already exists, the
    // returned Err carries (key, value). The first writer wins; subsequent
    // identical inserts succeed at the user-observable layer because the
    // first one's bytes are deterministic-equal to ours.
    let _ = GLOBAL.inner.insert_sync(key, Arc::clone(&arc));
    arc
}

/// Evict entries with `commit_version <= up_to`. O(evicted + log N): the
/// CV-first key shape makes the eviction a contiguous range over the
/// leading u64. Called periodically by any bridge after advancing its
/// watermark. Best-effort: a single bridge wins the CAS and runs the
/// drain; concurrent losers no-op.
pub(crate) fn cache_evict_up_to(up_to: u64) {
    let prev = GLOBAL.evicted_up_to.load(Ordering::Relaxed);
    if up_to <= prev {
        return;
    }
    if GLOBAL
        .evicted_up_to
        .compare_exchange(prev, up_to, Ordering::Relaxed, Ordering::Relaxed)
        .is_ok()
    {
        // Inclusive upper bound at the max sentinel within `cv == up_to`
        // — evicts every key whose first component (commit_version) <= up_to,
        // across all repository instances and change_idx values.
        let hi = (up_to, u64::MAX, usize::MAX);
        GLOBAL.inner.remove_range_sync(..=hi);
    }
}
