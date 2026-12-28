//! Lifetime guard of one repository instance's shared-cache presence (B10-1).
//!
//! The decode and deliver caches are process-global. Without a lifetime tie,
//! the entries of a removed repository instance (record bytes, interner
//! views, serialised payloads) would stay parked in the static caches until
//! the process ends: the per-event eviction only reaches `mark` versions,
//! and a removed instance never produces a newer event. Every active
//! subscription bridge holds an [`InstanceGuard`] per repository instance;
//! the guard that empties the registry entry purges the instance's entries
//! and mark from both caches.

use std::sync::{Arc, LazyLock, Weak};

use scc::HashMap;
use shamir_collections::THasher;

use crate::subscriptions::decode_cache::cache_purge;
use crate::subscriptions::deliver_cache::deliver_cache_purge;

/// Marker shared by the guards of one instance: its presence in the
/// registry is what keeps the instance's cache entries alive.
struct InstanceLive;

static LIVE: LazyLock<HashMap<u64, Weak<InstanceLive>, THasher>> =
    LazyLock::new(|| HashMap::with_hasher(THasher::default()));

/// Kept by every active bridge per repository instance. Dropping the last
/// guard of an instance purges its cache entries and eviction mark.
pub(crate) struct InstanceGuard {
    _live: Option<Arc<InstanceLive>>,
    instance: u64,
}

/// Register the calling bridge as an active handler of `repo_instance`.
pub(crate) fn acquire_instance_guard(repo_instance: u64) -> InstanceGuard {
    let mut entry = LIVE.entry_sync(repo_instance).or_default();
    let live = entry.get().upgrade().unwrap_or_else(|| {
        let fresh = Arc::new(InstanceLive);
        *entry.get_mut() = Arc::downgrade(&fresh);
        fresh
    });
    InstanceGuard {
        _live: Some(live),
        instance: repo_instance,
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        // Release this guard's strong reference first: only the guard whose
        // drop empties the registry entry purges the caches, and the
        // `remove_if_sync` liveness check must see zero strong references.
        self._live = None;
        let instance = self.instance;
        // The registry entry lock is held for the liveness check AND the
        // purge: a concurrent `acquire_instance_guard` for the same token
        // either ran before (a guard it handed out keeps the check false) or
        // blocks here and starts a fresh entry after the purge.
        let _ = LIVE.remove_if_sync(&instance, |weak| {
            if weak.strong_count() != 0 {
                return false;
            }
            cache_purge(instance);
            deliver_cache_purge(instance);
            true
        });
    }
}
