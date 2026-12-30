//! Per-address concurrency and fixed-window request-rate admission.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use scc::HashMap;
use shamir_collections::THasher;

/// Per-address concurrent connection and request-rate limits.
pub struct AddressAdmission {
    active: HashMap<IpAddr, Arc<AtomicUsize>, THasher>,
    requests: HashMap<IpAddr, (u128, usize), THasher>,
    max_active: usize,
    max_requests: usize,
    window: Duration,
    started: Instant,
    last_purge: AtomicU64,
}

/// Reason one address was refused admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressRefusal {
    /// The address already has its maximum number of active tokens.
    Active,
    /// The address used its request quota in the current window.
    Rate,
}

impl AddressAdmission {
    /// Creates per-address active-connection and fixed-window request quotas.
    pub fn with_limits(max_active: usize, max_requests: usize, window: Duration) -> Self {
        Self {
            active: HashMap::with_hasher(THasher::default()),
            requests: HashMap::with_hasher(THasher::default()),
            max_active: max_active.max(1),
            max_requests: max_requests.max(1),
            window,
            started: Instant::now(),
            last_purge: AtomicU64::new(0),
        }
    }

    fn window_index(&self) -> u128 {
        Self::window_index_for(self.started.elapsed(), self.window)
    }

    pub(super) fn window_index_for(elapsed: Duration, window: Duration) -> u128 {
        elapsed.as_nanos() / window.as_nanos().max(1)
    }

    fn reserve_active(&self, address: IpAddr) -> Result<Arc<AtomicUsize>, AddressRefusal> {
        let counter = self
            .active
            .entry_sync(address)
            .or_insert_with(|| Arc::new(AtomicUsize::new(0)))
            .get()
            .clone();
        counter
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < self.max_active).then_some(n + 1)
            })
            .map_err(|_| AddressRefusal::Active)?;
        Ok(counter)
    }

    fn remove_active(&self, address: IpAddr, counter: &Arc<AtomicUsize>) {
        counter.fetch_sub(1, Ordering::AcqRel);
        let _ = self.active.remove_if_sync(&address, |current| {
            current.load(Ordering::Acquire) == 0 && Arc::strong_count(current) <= 2
        });
    }

    fn purge_old_windows(&self, window: u128) {
        let elapsed_seconds = self.started.elapsed().as_secs();
        let last = self.last_purge.load(Ordering::Acquire);
        if elapsed_seconds > last
            && self
                .last_purge
                .compare_exchange(last, elapsed_seconds, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            self.requests
                .retain_sync(|_, (saved_window, _)| *saved_window >= window);
        }
    }

    pub(super) fn reserve_request(&self, address: IpAddr, window: u128) -> bool {
        self.purge_old_windows(window);
        match self.requests.entry_sync(address) {
            scc::hash_map::Entry::Occupied(mut entry) => {
                let (saved_window, count) = entry.get_mut();
                if *saved_window < window {
                    *saved_window = window;
                    *count = 1;
                    true
                } else if *count >= self.max_requests {
                    false
                } else {
                    *count += 1;
                    true
                }
            }
            scc::hash_map::Entry::Vacant(entry) => {
                entry.insert_entry((window, 1));
                true
            }
        }
    }

    /// Admits one request only when both per-IP quotas permit it.
    pub fn admit(self: &Arc<Self>, address: IpAddr) -> Result<AddressToken, AddressRefusal> {
        let counter = self.reserve_active(address)?;
        if !self.reserve_request(address, self.window_index()) {
            self.remove_active(address, &counter);
            return Err(AddressRefusal::Rate);
        }
        Ok(AddressToken {
            owner: Arc::clone(self),
            address,
            counter,
        })
    }
}

/// Active-connection slot retained for one admitted request.
pub struct AddressToken {
    owner: Arc<AddressAdmission>,
    address: IpAddr,
    counter: Arc<AtomicUsize>,
}

impl Drop for AddressToken {
    fn drop(&mut self) {
        self.owner.remove_active(self.address, &self.counter);
    }
}
