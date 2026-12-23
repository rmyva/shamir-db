//! One bound on the memory held by all read caches of the process.
//!
//! Every cache keeps its own limits; this is the ceiling over their sum. A
//! cache raises the shared total before it inserts and the removal listener
//! lowers it, so the total never runs below what is resident. A fill that does
//! not fit is not cached and starts a reclaim: caches not read since the last
//! reclaim are emptied first, then the busy ones give up a share of their
//! size. Reads only load and, at most once per reclaim, store an atomic.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use moka::future::Cache as MokaCache;
use shamir_collections::THasher;
use tokio::runtime::Handle;

use super::core::{CacheEntry, MemBufferState, Slot};
use super::MemBufferConfig;
use crate::types::RecordKey;

/// Default ceiling of [`ReadCacheBudget::process`].
pub const DEFAULT_READ_CACHE_MAX_BYTES: usize = 512 * 1024 * 1024;

/// The longest TTL moka accepts; it panics on a longer one.
const MAX_CACHE_TTL: Duration = Duration::from_secs(1_000 * 365 * 24 * 60 * 60);

/// The shared ceiling and the caches under it.
pub struct ReadCacheBudget {
    max_bytes: AtomicUsize,
    held: AtomicUsize,
    /// Advanced by every reclaim; a cache not read since is idle.
    epoch: AtomicU64,
    next_member: AtomicU64,
    members: scc::HashMap<u64, Weak<MemBufferState>, THasher>,
    reclaiming: AtomicBool,
}

impl ReadCacheBudget {
    pub fn new(max_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            max_bytes: AtomicUsize::new(max_bytes),
            held: AtomicUsize::new(0),
            epoch: AtomicU64::new(1),
            next_member: AtomicU64::new(0),
            members: scc::HashMap::with_hasher(THasher::default()),
            reclaiming: AtomicBool::new(false),
        })
    }

    /// The budget of every store that was not given its own.
    pub fn process() -> &'static Arc<Self> {
        static PROCESS: OnceLock<Arc<ReadCacheBudget>> = OnceLock::new();
        PROCESS.get_or_init(|| Self::new(DEFAULT_READ_CACHE_MAX_BYTES))
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes.load(Ordering::Relaxed)
    }

    /// Change the ceiling; `0` turns read caching off.
    pub fn set_max_bytes(self: &Arc<Self>, max_bytes: usize) {
        self.max_bytes.store(max_bytes, Ordering::Relaxed);
        if self.held_bytes() > max_bytes {
            self.request_reclaim();
        }
    }

    /// Accounting weight of the resident entries of all caches.
    pub fn held_bytes(&self) -> usize {
        self.held.load(Ordering::Acquire)
    }

    fn try_hold(&self, weight: usize) -> bool {
        let max = self.max_bytes();
        self.held
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |held| {
                held.checked_add(weight).filter(|after| *after <= max)
            })
            .is_ok()
    }

    fn release(&self, weight: usize) {
        self.held.fetch_sub(weight, Ordering::AcqRel);
    }

    pub(super) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Relaxed)
    }

    pub(super) fn join(&self, state: Weak<MemBufferState>) -> u64 {
        let id = self.next_member.fetch_add(1, Ordering::Relaxed);
        let _ = self.members.insert_sync(id, state);
        id
    }

    pub(super) fn leave(&self, id: u64) {
        self.members.remove_sync(&id);
    }

    /// Start one reclaim in the background unless one runs.
    pub(super) fn request_reclaim(self: &Arc<Self>) {
        if self.reclaiming.swap(true, Ordering::AcqRel) {
            return;
        }
        let running = Reclaiming(Arc::clone(self));
        if let Ok(runtime) = Handle::try_current() {
            runtime.spawn(async move { running.0.reclaim().await });
        }
    }

    /// Bring the total down to nine tenths of the ceiling.
    pub async fn reclaim(&self) {
        let epoch = self.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let mut members = Vec::new();
        self.members.iter_sync(|_, state| {
            members.extend(state.upgrade());
            true
        });
        for state in &members {
            state.shard().cache.run_pending_tasks().await;
        }

        let target = self.max_bytes() - self.max_bytes() / 10;
        // The longest idle first; cached, because reads move the key meanwhile.
        members.sort_by_cached_key(|state| state.last_read());
        let mut busy = Vec::new();
        for state in members {
            if self.held_bytes() <= target {
                return;
            }
            if state.last_read() + 1 < epoch {
                state.empty_cache();
            } else {
                busy.push(state);
            }
        }

        let excess = self.held_bytes().saturating_sub(target) as u128;
        let total: u128 = busy
            .iter()
            .map(|state| state.shard().account.held() as u128)
            .sum();
        if excess == 0 || total == 0 {
            return;
        }
        for state in busy {
            let shard = state.shard();
            let share = (shard.account.held() as u128 * excess).div_ceil(total);
            shard.trim(share as usize).await;
        }
    }
}

/// Clears the flag however the reclaim ends.
struct Reclaiming(Arc<ReadCacheBudget>);

impl Drop for Reclaiming {
    fn drop(&mut self) {
        self.0.reclaiming.store(false, Ordering::Release);
    }
}

/// What one moka instance holds of the budget.
pub(super) struct CacheAccount {
    budget: Arc<ReadCacheBudget>,
    held: AtomicUsize,
}

impl CacheAccount {
    fn try_add(&self, weight: usize) -> bool {
        let fits = self.budget.try_hold(weight);
        if fits {
            self.held.fetch_add(weight, Ordering::AcqRel);
        }
        fits
    }

    fn remove(&self, weight: usize) {
        let before = self
            .held
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |held| {
                Some(held.saturating_sub(weight))
            })
            .unwrap_or_else(|held| held);
        self.budget.release(before.min(weight));
    }

    fn held(&self) -> usize {
        self.held.load(Ordering::Acquire)
    }

    /// Give everything back ahead of the instance being dropped.
    pub(super) fn release_all(&self) {
        self.budget.release(self.held.swap(0, Ordering::AcqRel));
    }
}

impl Drop for CacheAccount {
    fn drop(&mut self) {
        self.release_all();
    }
}

/// One moka instance and its account.
pub(super) struct CacheShard {
    pub(super) cache: MokaCache<RecordKey, CacheEntry, THasher>,
    pub(super) account: Arc<CacheAccount>,
    max_capacity: u64,
    min_weight: u32,
}

impl CacheShard {
    pub(super) fn new(cfg: &MemBufferConfig, budget: &Arc<ReadCacheBudget>) -> Self {
        // moka cannot express two independent limits. Scale each positive
        // entry's weight to ceil(max_bytes / max_entries), preserving byte
        // weight except where the count cap requires conservative rounding.
        // Zero disables the cache.
        let max_entries = cfg.max_entries;
        let entry_weight_cap = (u32::MAX as usize).saturating_mul(max_entries);
        let max_capacity = if max_entries == 0 || cfg.max_bytes == 0 {
            0
        } else {
            cfg.max_bytes.min(entry_weight_cap) as u64
        };
        let min_weight = if max_capacity == 0 {
            u32::MAX
        } else {
            max_capacity.div_ceil(max_entries as u64) as u32
        };
        let account = Arc::new(CacheAccount {
            budget: Arc::clone(budget),
            held: AtomicUsize::new(0),
        });
        let removed = Arc::clone(&account);
        // The cache is only a read accelerator, `dirty` is the authority, so
        // moka may evict freely; the listener keeps the account.
        let mut builder = MokaCache::builder()
            .max_capacity(max_capacity)
            .weigher(|_: &RecordKey, entry: &CacheEntry| entry.weight)
            .eviction_listener(move |_, entry: CacheEntry, _| {
                removed.remove(entry.weight as usize)
            });
        if let Some(ttl) = cfg.ttl_ms {
            builder = builder.time_to_live(Duration::from_millis(ttl).min(MAX_CACHE_TTL));
        }
        Self {
            cache: builder.build_with_hasher(THasher::default()),
            account,
            max_capacity,
            min_weight,
        }
    }

    /// The weight of an entry, `None` when this cache would never keep it.
    fn weight_of(&self, key: &RecordKey, slot: &Slot) -> Option<u32> {
        if self.max_capacity == 0 {
            return None;
        }
        let bytes = match slot {
            Slot::Live(value) => key.len().saturating_add(value.len()),
            Slot::Tombstone => key.len(),
        };
        let weight = (bytes.min(u32::MAX as usize) as u32).max(self.min_weight);
        (u64::from(weight) <= self.max_capacity).then_some(weight)
    }

    /// Insert a clean read, unless the budget has no room for it.
    pub(super) async fn fill(&self, key: RecordKey, rev: u64, slot: Slot) {
        let Some(weight) = self.weight_of(&key, &slot) else {
            return;
        };
        if !self.account.try_add(weight as usize) {
            // Nothing held: nothing a reclaim could free.
            if self.account.budget.held_bytes() > 0 {
                self.account.budget.request_reclaim();
            }
            return;
        }
        let entry = CacheEntry { rev, slot, weight };
        self.cache.insert(key, entry).await;
    }

    /// Evict about `weight` of entries.
    async fn trim(&self, weight: usize) {
        let mut picked = Vec::new();
        let mut sum = 0usize;
        for (key, entry) in self.cache.iter() {
            if sum >= weight {
                break;
            }
            sum = sum.saturating_add(entry.weight as usize);
            picked.push(key);
        }
        for key in picked {
            self.cache.invalidate(&*key).await;
        }
        self.cache.run_pending_tasks().await;
    }
}
