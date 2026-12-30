//! Per-address concurrency and fixed-window request-rate admission.

use std::net::{IpAddr, Ipv6Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use scc::HashMap;
use shamir_collections::THasher;

/// Per-address concurrent connection and request-rate limits.
pub struct AddressAdmission {
    active: HashMap<IpAddr, Arc<AtomicUsize>, THasher>,
    active_gate: Mutex<()>,
    requests: HashMap<IpAddr, (u128, usize), THasher>,
    max_active: usize,
    max_requests: usize,
    window: Duration,
    started: Instant,
    last_purge: Mutex<u128>,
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
            active_gate: Mutex::new(()),
            requests: HashMap::with_hasher(THasher::default()),
            max_active: max_active.max(1),
            max_requests: max_requests.max(1),
            window,
            started: Instant::now(),
            last_purge: Mutex::new(0),
        }
    }

    fn window_index(&self) -> u128 {
        Self::window_index_for(self.started.elapsed(), self.window)
    }

    pub(super) fn window_index_for(elapsed: Duration, window: Duration) -> u128 {
        elapsed.as_nanos() / window.as_nanos().max(1)
    }

    fn host_of(address: IpAddr) -> IpAddr {
        match address.to_canonical() {
            IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << 64))),
            v4 => v4,
        }
    }

    fn reserve_active(&self, address: IpAddr) -> Result<Arc<AtomicUsize>, AddressRefusal> {
        let _active_guard = self
            .active_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let address = Self::host_of(address);
        let counter = self
            .active
            .entry_sync(address)
            .or_insert_with(|| Arc::new(AtomicUsize::new(0)))
            .get()
            .clone();
        if counter
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < self.max_active).then_some(n + 1)
            })
            .is_err()
        {
            drop(counter);
            let _ = self.active.remove_if_sync(&address, |current| {
                current.load(Ordering::Acquire) == 0 && Arc::strong_count(current) <= 2
            });
            return Err(AddressRefusal::Active);
        }
        Ok(counter)
    }

    fn remove_active(&self, address: IpAddr, counter: &Arc<AtomicUsize>) {
        let _active_guard = self
            .active_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        counter.fetch_sub(1, Ordering::AcqRel);
        let _ = self.active.remove_if_sync(&address, |current| {
            Arc::ptr_eq(current, counter)
                && current.load(Ordering::Acquire) == 0
                && Arc::strong_count(current) <= 2
        });
    }

    pub(super) fn reserve_request(&self, address: IpAddr, window: u128) -> bool {
        let mut last = self
            .last_purge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if window < *last {
            return false;
        }
        if window > *last {
            *last = window;
            self.requests
                .retain_sync(|_, (saved_window, _)| *saved_window >= window);
        }
        let address = Self::host_of(address);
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

    /// Number of active counters retained for tests of simultaneous token drops.
    #[cfg(test)]
    pub(super) fn has_active_counter(&self, address: IpAddr) -> bool {
        self.active
            .read_sync(&Self::host_of(address), |_, _| true)
            .unwrap_or(false)
    }

    /// Admits one request only when both per-IP quotas permit it.
    pub fn admit(self: &Arc<Self>, address: IpAddr) -> Result<AddressToken, AddressRefusal> {
        let address = Self::host_of(address);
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
