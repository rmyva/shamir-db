//! Bounded volatile replay admission for mcp-jack signatures.

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use mcp_jack::server::nonce::{NonceAdmissionError, NonceDecision};
use scc::HashMap;
use shamir_collections::THasher;

/// In-memory replay store with key and total upper bounds.
pub struct BoundedNonceAdmission {
    entries: HashMap<(String, String), i64, THasher>,
    per_key: HashMap<String, Arc<AtomicUsize>, THasher>,
    total_limit: usize,
    per_key_limit: usize,
    count: AtomicUsize,
    last_purge: AtomicI64,
    purge_gate: Mutex<()>,
}

impl BoundedNonceAdmission {
    /// Creates an empty store with positive global and per-key bounds.
    pub fn new(total_limit: usize, per_key_limit: usize) -> Option<Self> {
        if total_limit == 0 || per_key_limit == 0 {
            return None;
        }
        Some(Self {
            entries: HashMap::with_hasher(THasher::default()),
            per_key: HashMap::with_hasher(THasher::default()),
            total_limit,
            per_key_limit,
            count: AtomicUsize::new(0),
            last_purge: AtomicI64::new(i64::MIN),
            purge_gate: Mutex::new(()),
        })
    }

    fn purge_entries(&self, newest: i64) -> usize {
        self.entries.retain_sync(|(kid, _), until| {
            if *until >= newest {
                return true;
            }
            if let Some(counter) = self.per_key.read_sync(kid, |_, count| Arc::clone(count)) {
                counter.fetch_sub(1, Ordering::AcqRel);
            }
            self.count.fetch_sub(1, Ordering::AcqRel);
            false
        });
        self.per_key.retain_sync(|_, counter| {
            counter.load(Ordering::Acquire) != 0 || Arc::strong_count(counter) > 1
        });
        self.count.load(Ordering::Acquire)
    }

    /// Purges expired entries and returns the retained count.
    pub fn purge(&self, now: i64) -> usize {
        let _purge_guard = self
            .purge_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.last_purge.fetch_max(now, Ordering::AcqRel);
        self.purge_entries(self.last_purge.load(Ordering::Acquire))
    }

    /// Retained nonce count (reserved slots are included).
    pub fn retained(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }

    fn reserve(counter: &AtomicUsize, limit: usize) -> bool {
        counter
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < limit).then_some(n + 1)
            })
            .is_ok()
    }

    fn release(counter: &AtomicUsize) {
        counter.fetch_sub(1, Ordering::AcqRel);
    }

    fn cleanup_key_counter(&self, key_id: &str) {
        let _ = self.per_key.remove_if_sync(key_id, |current| {
            current.load(Ordering::Acquire) == 0 && Arc::strong_count(current) <= 2
        });
    }

    /// Atomically records a nonce, distinguishes replay, and refuses new entries at capacity.
    pub fn decide(
        &self,
        key_id: &str,
        nonce: &str,
        now: i64,
        retain_until: i64,
    ) -> Result<NonceDecision, NonceAdmissionError> {
        let _purge_guard = self
            .purge_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous_purge = self.last_purge.fetch_max(now, Ordering::AcqRel);
        let newest_purge = self.last_purge.load(Ordering::Acquire);
        if now > previous_purge {
            self.purge_entries(newest_purge);
        }

        let key = (key_id.to_owned(), nonce.to_owned());
        match self.entries.entry_sync(key) {
            scc::hash_map::Entry::Occupied(mut entry) => {
                if *entry.get() >= now {
                    return Ok(NonceDecision::Replay);
                }
                entry.insert(retain_until);
                Ok(NonceDecision::Recorded)
            }
            scc::hash_map::Entry::Vacant(entry) => {
                if retain_until < newest_purge {
                    return Err(NonceAdmissionError::Unavailable);
                }
                let per_key = self
                    .per_key
                    .entry_sync(key_id.to_owned())
                    .or_insert_with(|| Arc::new(AtomicUsize::new(0)))
                    .get()
                    .clone();
                if !Self::reserve(&self.count, self.total_limit) {
                    drop(per_key);
                    self.cleanup_key_counter(key_id);
                    return Err(NonceAdmissionError::Unavailable);
                }
                if !Self::reserve(&per_key, self.per_key_limit) {
                    Self::release(&self.count);
                    drop(per_key);
                    self.cleanup_key_counter(key_id);
                    return Err(NonceAdmissionError::Unavailable);
                }
                entry.insert_entry(retain_until);
                Ok(NonceDecision::Recorded)
            }
        }
    }
}
