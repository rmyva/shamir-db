use crate::types::common::{new_dash_map_wc, TDashMap};
use arc_swap::ArcSwap;
use dashmap::mapref::entry::Entry;
#[cfg(test)]
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(test)]
use std::sync::TryLockError;
use std::sync::{Arc, OnceLock};

#[cfg(test)]
thread_local! {
    static FAIL_NEXT_REVERSE_SET: Cell<bool> = const { Cell::new(false) };
}

use super::quota::{
    process_interner_budget, process_resident_bytes, resident_name_cost, ProcessInternerBudget,
    QuotaCounters, QuotaRejection, MAX_REGISTRATION_NAME_BYTES, MAX_REPO_REGISTRATION_BYTES,
    MAX_REPO_REGISTRATION_NAMES,
};
use super::{InternerError, InternerKey, InternerQuota, TouchInd, UserKey};

/// Complete reverse-spine dictionary view captured at one snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictionarySnapshot {
    pub entries: Vec<(InternerKey, UserKey)>,
    pub watermark: u64,
}

/// A thread-safe, two-way map for interning strings into compact binary IDs.
///
/// **Reverse-lookup layout (Opt G + Op B + #501):** the `id → str`
/// direction is an `ArcSwap<Vec<OnceLock<Arc<str>>>>`. Readers do a
/// single atomic load (no shared-lock acquire/release atomic-counter
/// bouncing across cores) then read the leaf `OnceLock` — a flat,
/// single-index (`rev[id]`) lookup, unchanged from the previous
/// `Option<Arc<str>>` shape. **The read path never takes a lock of any
/// kind** — this property is unaffected by the rest of this note.
///
/// **#501 (doubling growth + single-writer critical section):** the
/// reverse spine no longer clones the WHOLE vec on every first-touch.
/// Growth is *doubling* (only when `id >= cur.len()`, cloning the
/// current vec into a bigger one), so total clone work across N
/// first-touches is a geometric series ≈ 2N — **O(N)**, not the old
/// **O(N²)**. Once capacity exists, landing a value is a single
/// `OnceLock::set` with no clone at all.
///
/// A first attempt at this made growth-and-set fully lock-free via a
/// two-phase "ensure capacity, then set, then confirm-and-retry-if-
/// orphaned" CAS protocol — it had a genuine, reproducible data-loss
/// race: a grower's clone-forward reads each cell one at a time (a
/// non-atomic window over N cells), so a concurrent writer's in-place
/// `set` on the SAME still-live vec can land, pass its own "am I still
/// live" confirmation check (because the grow's swap hadn't happened
/// *yet*), and then be silently dropped moments later when the grow's
/// swap lands using a clone that was read *before* that `set`. Making
/// this airtight lock-free needs a seqlock-style generation counter
/// around every grow; instead, `reverse_write_lock` serializes ALL
/// reverse-spine WRITES (first-touch population, both from `touch_ind`
/// and `touch_with_id`) behind a single, rarely-contended
/// `std::sync::Mutex` — a low-frequency/setup-only exception, per this
/// repo's own concurrency ideology (writes here happen once per
/// distinct field NAME ever seen, never on the read-hot decode path).
/// The single-writer invariant eliminates the race class outright: with
/// no concurrent mutation of `reverse` possible while the lock is held,
/// ensure-capacity + set is one atomic step, no CAS-retry/confirm dance
/// needed. Every read (`get_str`/`with_str`/`reverse_snapshot`/
/// `all_entries`/`entries_after`/`entries_in_id_range`) never touches
/// this lock — reads stay 100% lock-free via `ArcSwap::load`,
/// unaffected by write contention.
///
/// **Op B (Arc<str> spine):** each slot holds `Arc<str>` rather than
/// an owned `UserKey(String)`; capacity-ensure clones bump the Arc
/// refcount — O(1) per slot — rather than copying owned bytes.
///
/// The forward direction (`UserKey → id`) stays a `TDashMap` —
/// it's sharded and already scales nearly linearly with thread
/// count. Every forward write occurs only after the reverse slot is set,
/// under the same writer mutex used by automatic and explicit IDs.
#[derive(Debug)]
pub struct Interner {
    map_user_to_interned: TDashMap<UserKey, InternerKey>,
    /// Reverse direction — `vec[id as usize]` holds an `Arc<str>` once
    /// set. Indexed by raw `id`; entry `0` is always an unset
    /// `OnceLock` (sentinel, ids start at 1). An unset slot reads as
    /// `None` via `.get()` — this covers both "reserved-but-unswapped"
    /// and "grown-but-not-yet-filled" ids with the same collapsed
    /// semantics the previous `Option<Arc<str>>` design had (a
    /// resized-but-unset slot was plain `None` there too).
    ///
    /// #501: doubling-growth capacity-ensure + `OnceLock::set` so a
    /// first-touch that finds capacity already present clones nothing.
    /// All MUTATION of this field is serialized by `reverse_write_lock`;
    /// reads never touch that lock.
    reverse: ArcSwap<Vec<OnceLock<Arc<str>>>>,
    /// #501: serializes reverse-spine WRITES only (first-touch
    /// `touch_ind` and `touch_with_id`, including growth and forward-map
    /// insertion so readers cannot observe a partially published pair.
    /// See the struct doc for why a single-writer critical section
    /// replaced an earlier fully-lock-free attempt that had a data-loss
    /// race. Never taken by any read path.
    reverse_write_lock: std::sync::Mutex<()>,
    current_id: AtomicU64,
    published_generation: AtomicU64,
    quota: Option<InternerQuota>,
    /// Repo label threaded into `InternerError::QuotaExceeded` so the
    /// message names the repository (empty for scratch/new interners).
    quota_label: String,
    counters: QuotaCounters,
    /// Process-wide budget this interner charges for every admitted name.
    process_budget: Arc<ProcessInternerBudget>,
    #[cfg(test)]
    all_entries_calls: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    max_id_slots_inspected: std::sync::atomic::AtomicUsize,
}

impl Default for Interner {
    fn default() -> Self {
        Self::new()
    }
}

impl Interner {
    /// Creates a new, empty Interner charging the process-wide budget.
    pub fn new() -> Interner {
        Self::empty(process_interner_budget())
    }

    /// Creates a new, empty Interner charging `process_budget`.
    pub fn with_process_budget(process_budget: Arc<ProcessInternerBudget>) -> Interner {
        Self::empty(process_budget)
    }

    fn empty(process_budget: Arc<ProcessInternerBudget>) -> Interner {
        Interner {
            map_user_to_interned: new_dash_map_wc(64),
            // index 0 reserved (sentinel) — a single unset OnceLock.
            reverse: ArcSwap::from_pointee(vec![OnceLock::new()]),
            reverse_write_lock: std::sync::Mutex::new(()),
            current_id: AtomicU64::new(0),
            published_generation: AtomicU64::new(0),
            quota: None,
            quota_label: String::new(),
            counters: QuotaCounters::new(0, 0),
            process_budget,
            #[cfg(test)]
            all_entries_calls: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            max_id_slots_inspected: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Creates a new Interner from a pre-existing state.
    /// This is used to "hydrate" interner from a persistent store.
    pub fn with_state(initial_data: Vec<(InternerKey, UserKey)>) -> Result<Self, InternerError> {
        Self::hydrate(initial_data, None, String::new(), process_interner_budget())
    }

    /// [`Interner::with_state`] charging `process_budget`.
    pub fn with_state_and_process_budget(
        initial_data: Vec<(InternerKey, UserKey)>,
        process_budget: Arc<ProcessInternerBudget>,
    ) -> Result<Self, InternerError> {
        Self::hydrate(initial_data, None, String::new(), process_budget)
    }

    /// Creates an interner with cumulative admission limits and hydrated counters.
    pub fn with_quota(
        initial_data: Vec<(InternerKey, UserKey)>,
        quota: InternerQuota,
    ) -> Result<Self, InternerError> {
        Self::with_labeled_quota(initial_data, quota, String::new())
    }

    /// [`Interner::with_quota`] with a repo label embedded in quota errors.
    pub fn with_labeled_quota(
        initial_data: Vec<(InternerKey, UserKey)>,
        quota: InternerQuota,
        label: String,
    ) -> Result<Self, InternerError> {
        Self::hydrate(initial_data, Some(quota), label, process_interner_budget())
    }

    /// [`Interner::with_labeled_quota`] charging `process_budget`.
    pub fn with_labeled_quota_and_process_budget(
        initial_data: Vec<(InternerKey, UserKey)>,
        quota: InternerQuota,
        label: String,
        process_budget: Arc<ProcessInternerBudget>,
    ) -> Result<Self, InternerError> {
        Self::hydrate(initial_data, Some(quota), label, process_budget)
    }

    fn hydrate(
        initial_data: Vec<(InternerKey, UserKey)>,
        quota: Option<InternerQuota>,
        label: String,
        process_budget: Arc<ProcessInternerBudget>,
    ) -> Result<Self, InternerError> {
        let (count, logical_bytes, max_id) = {
            let mut ids = shamir_collections::TFxMap::default();
            let mut names = shamir_collections::TFxMap::default();
            let mut distinct = shamir_collections::TFxSet::default();
            let mut max_id: u64 = 0;
            for (key, name) in &initial_data {
                Self::validate_registration_name(name.as_str())?;
                let id = key.id();
                if id == 0 {
                    return Err(InternerError::ReservedId);
                }
                if let Some(existing) = ids.insert(id, name.as_str()) {
                    if existing != name.as_str() {
                        return Err(InternerError::IdConflict {
                            id,
                            existing: existing.to_owned(),
                            requested: name.as_str().to_owned(),
                        });
                    }
                }
                if let Some(existing) = names.insert(name.as_str(), id) {
                    if existing != id {
                        return Err(InternerError::NameConflict {
                            name: name.as_str().to_owned(),
                            existing,
                            requested: id,
                        });
                    }
                }
                distinct.insert(name.as_str());
                max_id = max_id.max(id);
            }
            let count = u64::try_from(distinct.len()).unwrap_or(u64::MAX);
            let logical_bytes = distinct.iter().fold(0u64, |sum, name| {
                sum.saturating_add(u64::try_from(name.len()).unwrap_or(u64::MAX))
            });
            (count, logical_bytes, max_id)
        };
        // +1 because vec is sized to hold index `max_id` (which is
        // the highest id assigned), plus the sentinel at 0. Unassigned
        // ids stay as unset `OnceLock`s (read as `None` — a gap).
        let size = usize::try_from(max_id)
            .ok()
            .and_then(|id| id.checked_add(1))
            .ok_or(InternerError::IdCollision { id: max_id })?;
        process_budget
            .reserve(
                count,
                logical_bytes,
                process_resident_bytes(count, logical_bytes),
            )
            .map_err(
                |QuotaRejection { kind, limit }| InternerError::QuotaExceeded {
                    label: label.clone(),
                    kind,
                    limit,
                },
            )?;
        let map_user_to_interned = new_dash_map_wc(initial_data.len());
        let mut reverse: Vec<OnceLock<Arc<str>>> = Vec::with_capacity(size);
        reverse.resize_with(size, OnceLock::new);
        for (interned_key, user_key) in initial_data {
            let id = interned_key.id();
            let arc: Arc<str> = Arc::from(user_key.as_str());
            map_user_to_interned.insert(user_key, interned_key);
            // Identical recaptures may already have populated this slot.
            let _ = reverse[id as usize].set(arc);
        }
        let quota = quota.map(|q| InternerQuota {
            max_names: q.max_names.min(MAX_REPO_REGISTRATION_NAMES),
            max_bytes: q.max_bytes.min(MAX_REPO_REGISTRATION_BYTES),
        });
        Ok(Interner {
            map_user_to_interned,
            reverse: ArcSwap::from_pointee(reverse),
            reverse_write_lock: std::sync::Mutex::new(()),
            current_id: AtomicU64::new(max_id),
            published_generation: AtomicU64::new(count),
            quota,
            quota_label: label,
            counters: QuotaCounters::new(count, logical_bytes),
            process_budget,
            #[cfg(test)]
            all_entries_calls: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            max_id_slots_inspected: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    fn quota_error(&self, QuotaRejection { kind, limit }: QuotaRejection) -> InternerError {
        InternerError::QuotaExceeded {
            label: self.quota_label.clone(),
            kind,
            limit,
        }
    }

    fn refund_admission(&self, name_len: usize, logical_bytes: u64) {
        self.counters.refund(logical_bytes);
        self.process_budget
            .refund(1, logical_bytes, resident_name_cost(name_len));
    }

    /// Effective repository limits after hydration clamps, if enabled.
    pub fn quota_limits(&self) -> Option<InternerQuota> {
        self.quota
    }

    /// Returns the admitted distinct-name and UTF-8 byte counters.
    pub fn quota_usage(&self) -> (u64, u64) {
        self.counters.snapshot()
    }

    pub fn validate_registration_name(name: &str) -> Result<(), InternerError> {
        if name.is_empty() || name.contains('\0') {
            return Err(InternerError::InvalidName);
        }
        if name == "*" {
            return Err(InternerError::ReservedName);
        }
        if name.len() > MAX_REGISTRATION_NAME_BYTES {
            return Err(InternerError::InvalidName);
        }
        Ok(())
    }

    /// Gets an ID for a string, creating it if it doesn't exist.
    pub fn touch_ind<S: AsRef<str>>(&self, str: S) -> Result<TouchInd, InternerError> {
        Self::validate_registration_name(str.as_ref())?;
        self.touch_ind_impl(str.as_ref(), true)
    }

    #[cfg(test)]
    pub(crate) fn touch_ind_with_test_hooks(
        &self,
        s: &str,
        after_reservation: impl FnOnce(),
        after_id_allocation: impl FnOnce(u64),
        between_publications: impl FnOnce(u64),
    ) -> Result<TouchInd, InternerError> {
        self.touch_ind_impl_with(
            s,
            true,
            after_reservation,
            after_id_allocation,
            between_publications,
        )
    }

    #[cfg(test)]
    pub(crate) fn touch_ind_with_test_hook(
        &self,
        s: &str,
        after_reservation: impl FnOnce(),
    ) -> Result<TouchInd, InternerError> {
        self.touch_ind_with_test_hooks(s, after_reservation, |_| {}, |_| {})
    }

    pub fn touch_ind_unmetered<S: AsRef<str>>(&self, str: S) -> Result<TouchInd, InternerError> {
        Self::validate_registration_name(str.as_ref())?;
        self.touch_ind_impl(str.as_ref(), false)
    }

    fn touch_ind_impl(&self, s: &str, enforce_quota: bool) -> Result<TouchInd, InternerError> {
        self.touch_ind_impl_with(s, enforce_quota, || {}, |_| {}, |_| {})
    }

    fn touch_ind_impl_with(
        &self,
        s: &str,
        enforce_quota: bool,
        after_reservation: impl FnOnce(),
        after_id_allocation: impl FnOnce(u64),
        between_publications: impl FnOnce(u64),
    ) -> Result<TouchInd, InternerError> {
        // Fast path: existing entry. `UserKey: Borrow<str>` lets the
        // DashMap lookup take a `&str` directly — no `String` alloc
        // on cache hits (the 99% case once the codec/query has warmed
        // up). Only the cold "first touch" path below allocates.
        if let Some(existing) = self.map_user_to_interned.get(s) {
            return Ok(TouchInd::Exists(existing.clone()));
        }

        let name_len = s.len();
        let bytes = u64::try_from(name_len).unwrap_or(u64::MAX);
        // Reserve quota before allocating the key/value, and roll back that
        // reservation on every failure before the forward entry is inserted.
        if enforce_quota {
            if let Some(quota) = self.quota {
                self.counters
                    .reserve(quota, bytes)
                    .map_err(|rejection| self.quota_error(rejection))?;
            } else {
                self.counters.count_unmetered(bytes);
            }
        } else {
            self.counters.count_unmetered(bytes);
        }
        if let Err(rejection) = self
            .process_budget
            .reserve(1, bytes, resident_name_cost(name_len))
        {
            self.counters.refund(bytes);
            return Err(self.quota_error(rejection));
        }

        // Test seam sits after admission but before ID allocation/map insertion.
        after_reservation();

        let _publication_guard = self
            .reverse_write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let key = UserKey::from_str(s);
        let arc: Arc<str> = Arc::from(s);
        // Automatic IDs and explicit IDs share the reverse-writer lock; publish
        // reverse first so forward readers cannot observe an unresolved ID.
        let Some(new_id) = self.current_id.load(Ordering::Relaxed).checked_add(1) else {
            self.refund_admission(name_len, bytes);
            return Err(InternerError::IdCollision { id: u64::MAX });
        };
        after_id_allocation(new_id);
        let new_key = InternerKey::new(new_id);
        match self.map_user_to_interned.entry(key) {
            Entry::Occupied(existing) => {
                self.refund_admission(name_len, bytes);
                Ok(TouchInd::Exists(existing.get().clone()))
            }
            Entry::Vacant(vacant) => {
                let Some(idx) = usize::try_from(new_id).ok() else {
                    self.refund_admission(name_len, bytes);
                    return Err(InternerError::IdCollision { id: new_id });
                };
                if !self.set_reverse_slot_locked(idx, arc) {
                    self.refund_admission(name_len, bytes);
                    return Err(InternerError::IdCollision { id: new_id });
                }
                between_publications(new_id);
                // Held over the count: whoever finds the name reads a generation
                // that has it, and does not take it for one already stored.
                let published = vacant.insert(new_key.clone());
                self.current_id.store(new_id, Ordering::Relaxed);
                self.published_generation.fetch_add(1, Ordering::Release);
                drop(published);
                Ok(TouchInd::New(new_key))
            }
        }
    }

    /// Gets the user key corresponding to an interned key.
    ///
    /// **Hot path (Opt G):** one `ArcSwap::load` (single atomic
    /// load, no read-lock acquire/release) + bounds-check + clone.
    /// Scales linearly across cores under read-heavy load.
    ///
    /// Returns `Option<Arc<str>>` — callers that previously used
    /// `.as_str()` can dereference the Arc directly (`&*arc` or
    /// via `Deref`).
    #[inline]
    pub fn get_str(&self, id: &InternerKey) -> Option<Arc<str>> {
        let rev = self.reverse.load();
        let idx = id.id() as usize;
        rev.get(idx).and_then(|slot| slot.get().cloned())
    }

    #[cfg(test)]
    pub(crate) fn publication_lock_held_for_test(&self) -> bool {
        matches!(
            self.reverse_write_lock.try_lock(),
            Err(TryLockError::WouldBlock)
        )
    }

    #[cfg(test)]
    pub(crate) fn set_current_id_for_test(&self, value: u64) {
        self.current_id.store(value, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn fail_next_reverse_set_for_test() {
        FAIL_NEXT_REVERSE_SET.with(|fail| fail.set(true));
    }

    /// #501: populate the reverse spine. Both automatic and explicit ID
    /// publication are serialized by `reverse_write_lock`; conflicting IDs
    /// are rejected before the forward map is exposed.
    ///
    /// Holds `reverse_write_lock` for the whole ensure-capacity-then-set
    /// step — see the struct doc for why this replaced an earlier
    /// fully-lock-free two-phase attempt that had a data-loss race.
    /// Growth (rare — only when `idx >= cur.len()`) doubles capacity, so
    /// total clone work across N monotonic touches is a geometric
    /// series ≈ 2N — O(N), not the old O(N²). The common case (capacity
    /// already present) is a single `OnceLock::set`, no clone.
    fn set_reverse_slot_locked(&self, idx: usize, arc: Arc<str>) -> bool {
        #[cfg(test)]
        if FAIL_NEXT_REVERSE_SET.with(|fail| fail.replace(false)) {
            return false;
        }
        let cur = self.reverse.load_full();
        if idx < cur.len() {
            return cur[idx].set(arc).is_ok();
        }
        self.reverse
            .store(Arc::new(Self::grown_reverse(&cur, idx, arc)));
        true
    }

    /// Build a new reverse vec doubled in capacity to cover `idx`,
    /// carrying every already-set cell of `cur` forward, then setting
    /// `idx` to `arc`. Cells are built explicitly (not via
    /// `OnceLock: Clone`, stabilized late) so this doesn't depend on a
    /// specific MSRV.
    ///
    /// MUST be called only while holding `reverse_write_lock` — no
    /// concurrent mutation of `cur` is possible while iterating it here.
    fn grown_reverse(
        cur: &[OnceLock<Arc<str>>],
        idx: usize,
        arc: Arc<str>,
    ) -> Vec<OnceLock<Arc<str>>> {
        let new_len = (cur.len() * 2).max(idx + 1);
        let mut new_rev: Vec<OnceLock<Arc<str>>> = Vec::with_capacity(new_len);
        for old_cell in cur.iter() {
            let cell = OnceLock::new();
            if let Some(v) = old_cell.get() {
                let _ = cell.set(v.clone());
            }
            new_rev.push(cell);
        }
        new_rev.resize_with(new_len, OnceLock::new);
        let _ = new_rev[idx].set(arc);
        new_rev
    }

    /// Snapshots the reverse-vec via a single `ArcSwap` load and
    /// returns the owning `Arc` so callers can do many lookups
    /// against the same slice without re-loading. Used by codecs
    /// that walk a value tree and resolve many keys against the
    /// interner in tight succession.
    ///
    /// Op B: slot type changed to `Arc<str>` — no semantic change
    /// for presence checks; callers that read the string dereference
    /// the Arc directly. #501: slot cell is now `OnceLock<Arc<str>>` —
    /// callers read via `slot.get()` (an unset slot = an unresolved id).
    pub fn reverse_snapshot(&self) -> Arc<Vec<OnceLock<Arc<str>>>> {
        self.reverse.load_full()
    }

    #[inline]
    pub fn with_str<R>(&self, id: &InternerKey, f: impl FnOnce(&str) -> R) -> Option<R> {
        let rev = self.reverse.load();
        let idx = id.id() as usize;
        rev.get(idx).and_then(|slot| slot.get()).map(|arc| f(arc))
    }

    /// Gets the interned key corresponding to a user key.
    /// Same Borrow<str> trick as `touch_ind` — no `String` alloc on
    /// the lookup; only the cache miss path would (and we just
    /// return None on miss anyway).
    pub fn get_ind<S: AsRef<str>>(&self, str: S) -> Option<InternerKey> {
        self.map_user_to_interned
            .get(str.as_ref())
            .map(|id| id.clone())
    }

    /// Returns the published generation for cache invalidation. It advances
    /// exactly once for each successful new automatic or explicit ID, together
    /// with its entry in the forward map: who finds a name reads a generation
    /// that has it, and who reads that generation finds the name. Rejected
    /// operations and existing-key lookups do not advance it. The generation is
    /// a change counter, not an entry count.
    #[inline]
    pub fn generation(&self) -> u64 {
        self.published_generation.load(Ordering::Acquire)
    }

    /// Returns the current number of interned keys.
    pub fn len(&self) -> usize {
        self.map_user_to_interned.len()
    }

    /// Returns true if the interner is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Resolves an ID only if this interner has issued and published it.
    /// This is the strict boundary for ID-bound operations; unlike replay
    /// APIs it never allocates or mutates the dictionary.
    pub fn require_issued_id(&self, id: u64) -> Result<UserKey, InternerError> {
        let reverse = self.reverse.load();
        let Some(name) = usize::try_from(id)
            .ok()
            .and_then(|index| reverse.get(index))
            .and_then(OnceLock::get)
        else {
            return Err(InternerError::IdNotIssued { id });
        };
        Ok(UserKey::from_str(name))
    }

    /// Create an InternedKey from a numeric ID.
    #[inline]
    pub fn make_key(&self, id: u64) -> InternerKey {
        InternerKey::new(id)
    }

    #[cfg(test)]
    pub(crate) fn all_entries_call_count(&self) -> usize {
        self.all_entries_calls.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn max_published_id_reverse_slots_inspected(&self) -> usize {
        self.max_id_slots_inspected.load(Ordering::Relaxed)
    }

    /// Highest currently published reverse ID, or zero when empty.
    pub fn max_published_id(&self) -> u64 {
        let reverse = self.reverse.load();
        #[cfg(test)]
        self.max_id_slots_inspected
            .fetch_add(reverse.len(), Ordering::Relaxed);
        reverse
            .iter()
            .rposition(|slot| slot.get().is_some())
            .unwrap_or(0) as u64
    }

    /// Capture all published entries and the contiguous watermark from one reverse-spine snapshot.
    pub fn dictionary_snapshot(&self, since: u64) -> Result<DictionarySnapshot, InternerError> {
        let _publication_guard = self
            .reverse_write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let reverse = self.reverse.load_full();
        let mut entries = Vec::new();
        let mut watermark = 0u64;
        let mut gap = false;
        for (index, slot) in reverse.iter().enumerate().skip(1) {
            match slot.get() {
                Some(name) => {
                    // #2694: filter BEFORE building the owned `UserKey`, so
                    // the copy cost depends on the delta, not the whole
                    // dictionary. The watermark still scans every slot.
                    if index as u64 > since {
                        entries.push((InternerKey::new(index as u64), UserKey::from_str(name)));
                    }
                    if !gap {
                        watermark = index as u64;
                    }
                }
                None => gap = true,
            }
        }
        if since > watermark {
            return Err(InternerError::IdCollision { id: since });
        }
        Ok(DictionarySnapshot { entries, watermark })
    }

    /// Capture the published dictionary at one reverse-spine snapshot. Returns
    /// entries only when `entry_bytes` summed over entries with id > `since`
    /// plus `fixed_bytes(watermark, entry_count)` fits `budget_bytes`; on
    /// overflow returns `(None, watermark)` without cloning any spelling.
    pub fn dictionary_snapshot_within(
        &self,
        since: u64,
        budget_bytes: usize,
        entry_bytes: impl Fn(u64, &str) -> usize,
        fixed_bytes: impl Fn(u64, usize) -> usize,
    ) -> Result<(Option<DictionarySnapshot>, u64), InternerError> {
        let _publication_guard = self
            .reverse_write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let reverse = self.reverse.load_full();
        let mut watermark = 0u64;
        let mut gap = false;
        let mut entry_count = 0usize;
        let mut total = 0usize;
        for (index, slot) in reverse.iter().enumerate().skip(1) {
            match slot.get() {
                Some(name) => {
                    if !gap {
                        watermark = index as u64;
                    }
                    if index as u64 > since {
                        entry_count += 1;
                        total = total.saturating_add(entry_bytes(index as u64, name));
                    }
                }
                None => gap = true,
            }
        }
        if since > watermark {
            return Err(InternerError::IdCollision { id: since });
        }
        let fixed = fixed_bytes(watermark, entry_count);
        if total.checked_add(fixed).is_none_or(|n| n > budget_bytes) {
            return Ok((None, watermark));
        }
        let entries = reverse
            .iter()
            .enumerate()
            .skip(1)
            .filter_map(|(index, slot)| {
                if index as u64 <= since {
                    return None;
                }
                slot.get()
                    .map(|name| (InternerKey::new(index as u64), UserKey::from_str(name)))
            })
            .collect();
        Ok((Some(DictionarySnapshot { entries, watermark }), watermark))
    }

    /// Returns all interned entries as (InternerKey, UserKey) pairs.
    ///
    /// UserKey is reconstructed from the `Arc<str>` slot — this is a
    /// cold path (persistence / diagnostics), so the String allocation
    /// is acceptable.
    pub fn all_entries(&self) -> Vec<(InternerKey, UserKey)> {
        #[cfg(test)]
        self.all_entries_calls.fetch_add(1, Ordering::Relaxed);
        let rev = self.reverse.load();
        rev.iter()
            .enumerate()
            .filter_map(|(idx, slot)| {
                slot.get()
                    .map(|arc| (InternerKey::new(idx as u64), UserKey::from_str(&**arc)))
            })
            .collect()
    }

    /// Idempotently associate `name` with the exact `id`. Used by WAL recovery
    /// to replay interner deltas: each delta entry calls this so recovery
    /// rebuilds the same intern-id assignments durably present in past WAL
    /// records, even if the interner persist file was older.
    ///
    /// - If `name` is already mapped to `id`: no-op, Ok(()).
    /// - If `name` is mapped to a different id: Err (corrupt state).
    /// - If `id` is already used by a different name: Err (id collision).
    /// - Otherwise: insert atomically.
    pub fn touch_with_id(&self, name: &str, id: u64) -> Result<(), InternerError> {
        self.touch_with_id_impl(name, id)
    }

    fn touch_with_id_impl(&self, name: &str, id: u64) -> Result<(), InternerError> {
        self.touch_with_id_impl_with(name, id, |_| {})
    }

    #[cfg(test)]
    pub(crate) fn touch_with_id_with_test_hook(
        &self,
        name: &str,
        id: u64,
        hook: impl FnOnce(u64),
    ) -> Result<(), InternerError> {
        self.touch_with_id_impl_with(name, id, hook)
    }

    fn touch_with_id_impl_with(
        &self,
        name: &str,
        id: u64,
        between_publications: impl FnOnce(u64),
    ) -> Result<(), InternerError> {
        let _publication_guard = self
            .reverse_write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        Self::validate_registration_name(name)?;
        if id == 0 {
            return Err(InternerError::ReservedId);
        }

        let key = UserKey::from_str(name);

        if let Some(existing) = self.map_user_to_interned.get(name) {
            let existing_id = existing.id();
            return if existing_id == id {
                Ok(()) // idempotent
            } else {
                return Err(InternerError::NameConflict {
                    name: name.to_owned(),
                    existing: existing_id,
                    requested: id,
                });
            };
        }

        let Some(idx) = usize::try_from(id).ok() else {
            return Err(InternerError::IdCollision { id });
        };
        // Check reverse map for id collision before inserting.
        {
            let rev = self.reverse.load();
            if let Some(existing_arc) = rev.get(idx).and_then(|c| c.get()) {
                if &**existing_arc != name {
                    return Err(InternerError::IdConflict {
                        id,
                        existing: existing_arc.to_string(),
                        requested: name.to_owned(),
                    });
                }
                // Same name at same id — idempotent (shouldn't normally reach
                // here since forward map check above would catch it, but
                // defensive).
                return Ok(());
            }
        }

        // CAS into forward map — another thread may have raced us.
        match self.map_user_to_interned.entry(key) {
            Entry::Occupied(existing) => {
                let existing_id = existing.get().id();
                if existing_id == id {
                    Ok(())
                } else {
                    Err(InternerError::NameConflict {
                        name: name.to_owned(),
                        existing: existing_id,
                        requested: id,
                    })
                }
            }
            Entry::Vacant(vacant) => {
                let name_len = name.len();
                let name_bytes = u64::try_from(name_len).unwrap_or(u64::MAX);
                if let Err(rejection) =
                    self.process_budget
                        .reserve(1, name_bytes, resident_name_cost(name_len))
                {
                    return Err(self.quota_error(rejection));
                }
                let arc: Arc<str> = Arc::from(name);
                let new_key = InternerKey::new(id);
                if !self.set_reverse_slot_locked(idx, arc) {
                    self.process_budget
                        .refund(1, name_bytes, resident_name_cost(name_len));
                    return Err(InternerError::IdCollision { id });
                }
                between_publications(id);
                let published = vacant.insert(new_key);
                self.counters.count_unmetered(name_bytes);
                self.published_generation.fetch_add(1, Ordering::Release);
                drop(published);
                loop {
                    let cur = self.current_id.load(Ordering::Relaxed);
                    if cur >= id {
                        break;
                    }
                    if self
                        .current_id
                        .compare_exchange_weak(cur, id, Ordering::Relaxed, Ordering::Relaxed)
                        .is_ok()
                    {
                        break;
                    }
                }

                Ok(())
            }
        }
    }

    /// Returns the slice of interned entries whose ids fall in
    /// `(start_exclusive .. end_inclusive]`. Used by the persistence
    /// layer to capture only the delta added since the last persist
    /// without cloning the whole reverse vec.
    ///
    /// Both bounds are interpreted as raw ids (1-based — slot 0 is the
    /// sentinel). `end_inclusive` is clamped to the current reverse-vec
    /// length so a stale `end` from a concurrent reader is safe.
    ///
    /// UserKey is reconstructed from `Arc<str>` — cold path.
    pub fn entries_in_id_range(
        &self,
        start_exclusive: usize,
        end_inclusive: usize,
    ) -> Vec<(InternerKey, UserKey)> {
        let rev = self.reverse.load();
        let lo = start_exclusive.saturating_add(1);
        let hi = end_inclusive.min(rev.len().saturating_sub(1));
        if lo > hi {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(hi + 1 - lo);
        for idx in lo..=hi {
            if let Some(arc) = rev.get(idx).and_then(|c| c.get()) {
                out.push((InternerKey::new(idx as u64), UserKey::from_str(&**arc)));
            }
        }
        out
    }

    /// Captures the delta of entries with id > `start_exclusive`,
    /// reading the reverse vec atomically. Returns `(entries,
    /// new_high_water)` where `new_high_water` is the highest
    /// *gap-free* contiguous id present in the reverse vec at capture
    /// time — the persistence layer uses this (NOT `len()`) as the
    /// new `last_persisted_len`, because under concurrent `touch_ind`
    /// the forward map's `len()` can outrun the reverse vec by a
    /// window. Using the reverse-vec high-water mark guarantees we
    /// never advance past unwritten entries.
    ///
    /// Gaps: an unset slot — `Some(cell)` where `cell.get()` is `None`
    /// (reserved-but-unswapped id mid-`touch_ind`, a permanently leaked
    /// id, OR trailing doubling-growth capacity that no id has filled
    /// yet) — does **not** stop the scan; populated entries above it are
    /// still captured so they are not lost on restart. However, the
    /// high-water mark is frozen at the id just before the first gap, so
    /// the next `entries_after` call re-captures the gap slot once (if)
    /// it fills. #501: with doubling growth the vec length now exceeds
    /// the highest touched id, so the tail is a run of unset cells — the
    /// freeze logic already handles them exactly like any other gap
    /// (they contribute no entries and never advance new_high).
    ///
    /// UserKey is reconstructed from `Arc<str>` — cold path.
    pub fn entries_after(&self, start_exclusive: usize) -> (Vec<(InternerKey, UserKey)>, usize) {
        let rev = self.reverse.load();
        // `rev.len() - 1` is the highest id that has a slot. Some
        // slots in the captured range may still be unset if we're
        // reading mid-insert from another thread (or they are trailing
        // capacity) — but those will be picked up by the NEXT persist,
        // since we don't advance `last_persisted_len` past them.
        let hi_full = rev.len().saturating_sub(1);
        let lo = start_exclusive.saturating_add(1);
        if lo > hi_full {
            return (Vec::new(), start_exclusive);
        }
        let mut out = Vec::with_capacity(hi_full + 1 - lo);
        let mut new_high = start_exclusive;
        let mut gapped = false;
        for idx in lo..=hi_full {
            match rev.get(idx).map(|c| c.get()) {
                Some(Some(arc)) => {
                    out.push((InternerKey::new(idx as u64), UserKey::from_str(&**arc)));
                    // Only advance the high-water mark while the range is still
                    // gap-free; once a gap is seen we still capture present
                    // entries but must not claim to have persisted past the hole.
                    if !gapped {
                        new_high = idx;
                    }
                }
                Some(None) => {
                    // Unset slot: reserved-but-unswapped (concurrent touch_ind),
                    // a leaked id, or trailing doubling-growth capacity. Keep
                    // scanning so populated entries above it are still captured, but
                    // freeze new_high so the next persist re-captures this slot
                    // once (if) it fills.
                    gapped = true;
                }
                None => break, // past the end of the reverse vec
            }
        }
        (out, new_high)
    }
}

impl Drop for Interner {
    fn drop(&mut self) {
        let (names, logical_bytes) = self.counters.snapshot();
        if names == 0 && logical_bytes == 0 {
            return;
        }
        self.process_budget.refund(
            names,
            logical_bytes,
            process_resident_bytes(names, logical_bytes),
        );
    }
}
