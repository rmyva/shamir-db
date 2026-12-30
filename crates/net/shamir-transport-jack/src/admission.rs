//! Per-host connection and request-rate admission.

use std::net::{IpAddr, Ipv6Addr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use scc::HashMap;
use shamir_collections::THasher;

/// What one host uses; changed only under its map entry.
struct HostUse {
    active: usize,
    window: u64,
    requests: usize,
}

/// Limits of concurrent connections and of requests per window, both per host.
pub struct AddressAdmission {
    hosts: HashMap<IpAddr, HostUse, THasher>,
    max_active: usize,
    max_requests: usize,
    window: Duration,
    started: Instant,
    purged_window: AtomicU64,
}

/// Reason one address was refused admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressRefusal {
    /// The host already has its maximum number of active tokens.
    Active,
    /// The host used its request quota in the current window.
    Rate,
}

/// The address that stands for one host: an IPv4-mapped address is the IPv4 one, an IPv6
/// address is its `/64` prefix.
///
/// The rule of `host_of` in `shamir-connect/src/server/limits/lockout.rs`, repeated here because
/// this crate has no dependency on the login code of the other transports.
fn host_of(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << 64))),
        v4 => v4,
    }
}

impl AddressAdmission {
    /// Creates per-host quotas of active connections and of requests per fixed window.
    pub fn with_limits(max_active: usize, max_requests: usize, window: Duration) -> Self {
        Self {
            hosts: HashMap::with_hasher(THasher::default()),
            max_active: max_active.max(1),
            max_requests: max_requests.max(1),
            window,
            started: Instant::now(),
            purged_window: AtomicU64::new(0),
        }
    }

    fn window_number(&self) -> u64 {
        Self::window_number_at(self.started.elapsed(), self.window)
    }

    pub(super) fn window_number_at(elapsed: Duration, window: Duration) -> u64 {
        u64::try_from(elapsed.as_nanos() / window.as_nanos().max(1)).unwrap_or(u64::MAX)
    }

    /// Admits one connection only when both quotas of its host permit it.
    pub fn admit(self: &Arc<Self>, address: IpAddr) -> Result<AddressToken, AddressRefusal> {
        let host = host_of(address);
        self.reserve(host, self.window_number())?;
        Ok(AddressToken {
            owner: Arc::clone(self),
            host,
        })
    }

    /// Takes one active slot and one request of the window, or neither.
    pub(super) fn reserve(&self, host: IpAddr, window: u64) -> Result<(), AddressRefusal> {
        self.purge(window);
        let mut entry = self.hosts.entry_sync(host).or_insert_with(|| HostUse {
            active: 0,
            window,
            requests: 0,
        });
        let host_use = entry.get_mut();
        // A caller that read the clock just before the change counts in the newer window.
        if host_use.window < window {
            host_use.window = window;
            host_use.requests = 0;
        }
        if host_use.active >= self.max_active {
            return Err(AddressRefusal::Active);
        }
        if host_use.requests >= self.max_requests {
            return Err(AddressRefusal::Rate);
        }
        host_use.active += 1;
        host_use.requests += 1;
        Ok(())
    }

    /// Gives one active slot back; forgets a host that is idle and whose window is over.
    pub(super) fn release(&self, host: IpAddr, window: u64) {
        let _ = self.hosts.remove_if_sync(&host, |host_use| {
            host_use.active = host_use.active.saturating_sub(1);
            host_use.active == 0 && host_use.window < window
        });
    }

    /// Forgets the idle hosts of older windows, once per window.
    fn purge(&self, window: u64) {
        if self.purged_window.fetch_max(window, Ordering::AcqRel) < window {
            self.hosts
                .retain_sync(|_, host_use| host_use.active != 0 || host_use.window >= window);
        }
    }

    /// Whether the map holds an entry for the host of `address`.
    #[cfg(test)]
    pub(super) fn tracks(&self, address: IpAddr) -> bool {
        self.hosts.contains_sync(&host_of(address))
    }
}

/// Active slot of one admitted connection, given back on drop.
pub struct AddressToken {
    owner: Arc<AddressAdmission>,
    host: IpAddr,
}

impl Drop for AddressToken {
    fn drop(&mut self) {
        self.owner.release(self.host, self.owner.window_number());
    }
}
