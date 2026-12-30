//! Bounded volatile replay admission for mcp-jack signatures.

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

use mcp_jack::server::nonce::{NonceAdmissionError, NonceDecision};
use scc::hash_map::Entry;
use scc::HashMap;
use shamir_collections::THasher;

/// In-memory replay store with key and total upper bounds.
///
/// Lock order: an entry of `entries`, then an entry of `per_key`.
pub struct BoundedNonceAdmission {
    /// `(key id, nonce)` to the last second in which the signature is valid.
    entries: HashMap<(String, String), i64, THasher>,
    /// Retained nonces per key id; changed only under its entry, never kept at zero.
    per_key: HashMap<String, usize, THasher>,
    total_limit: usize,
    per_key_limit: usize,
    count: AtomicUsize,
    /// Newest time of a purge: nonces that ended before it may already be forgotten.
    purged_until: AtomicI64,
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
            purged_until: AtomicI64::new(i64::MIN),
        })
    }

    /// Purges expired entries and returns the retained count.
    pub fn purge(&self, now: i64) -> usize {
        // Raised before the scan, so whoever misses a removed entry sees the new time.
        let newest = self.purged_until.fetch_max(now, Ordering::AcqRel).max(now);
        self.forget_expired(newest);
        self.retained()
    }

    /// Retained nonce count (reserved slots are included).
    pub fn retained(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }

    fn forget_expired(&self, now: i64) {
        self.entries.retain_sync(|(key_id, _), until| {
            let live = *until >= now;
            if !live {
                self.release(key_id);
            }
            live
        });
    }

    /// Takes one slot of the key and one of the total, or neither.
    fn reserve(&self, key_id: &str) -> bool {
        let mut retained = self.per_key.entry_sync(key_id.to_owned()).or_insert(0);
        if *retained.get() >= self.per_key_limit {
            return false;
        }
        let total = self
            .count
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < self.total_limit).then_some(count + 1)
            });
        if total.is_err() {
            if *retained.get() == 0 {
                let _ = retained.remove();
            }
            return false;
        }
        *retained.get_mut() += 1;
        true
    }

    fn release(&self, key_id: &str) {
        self.count.fetch_sub(1, Ordering::AcqRel);
        let _ = self.per_key.remove_if_sync(key_id, |retained| {
            *retained = retained.saturating_sub(1);
            *retained == 0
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
        if self.purged_until.fetch_max(now, Ordering::AcqRel) < now {
            self.forget_expired(now);
        }
        match self
            .entries
            .entry_sync((key_id.to_owned(), nonce.to_owned()))
        {
            Entry::Occupied(mut entry) => {
                if *entry.get() >= now {
                    return Ok(NonceDecision::Replay);
                }
                entry.insert(retain_until);
            }
            Entry::Vacant(entry) => {
                // Read under the entry lock: a copy that took its `now` before the purge that
                // forgot the original must not be recorded as new.
                if retain_until < self.purged_until.load(Ordering::Acquire) {
                    return Err(NonceAdmissionError::Unavailable);
                }
                if !self.reserve(key_id) {
                    return Err(NonceAdmissionError::Unavailable);
                }
                entry.insert_entry(retain_until);
            }
        }
        Ok(NonceDecision::Recorded)
    }
}
