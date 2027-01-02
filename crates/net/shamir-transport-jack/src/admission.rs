//! What one host and one key may use at a time.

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
    body_bytes: usize,
    rejected_bodies: usize,
}

/// Limits of concurrent connections, of requests per window and of body bytes, all per host.
pub struct AddressAdmission {
    hosts: HashMap<IpAddr, HostUse, THasher>,
    max_active: usize,
    max_requests: usize,
    max_body_bytes: usize,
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
    /// Creates per-host quotas of active connections, of requests per fixed window and of body
    /// bytes held at once.
    pub fn with_limits(
        max_active: usize,
        max_requests: usize,
        max_body_bytes: usize,
        window: Duration,
    ) -> Self {
        Self {
            hosts: HashMap::with_hasher(THasher::default()),
            max_active: max_active.max(1),
            max_requests: max_requests.max(1),
            max_body_bytes,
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
            address,
        })
    }

    /// Takes one active slot and one request of the window, or neither.
    pub(super) fn reserve(&self, host: IpAddr, window: u64) -> Result<(), AddressRefusal> {
        self.purge(window);
        let mut entry = self.hosts.entry_sync(host).or_insert_with(|| HostUse {
            active: 0,
            window,
            requests: 0,
            body_bytes: 0,
            rejected_bodies: 0,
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

    /// Takes body bytes for a host with an active token, whose entry therefore exists.
    fn take_body_bytes(&self, host: IpAddr, bytes: usize) -> bool {
        self.hosts
            .update_sync(&host, |_, host_use| {
                let room = self.max_body_bytes.saturating_sub(host_use.body_bytes);
                let fits = bytes <= room;
                if fits {
                    host_use.body_bytes += bytes;
                }
                fits
            })
            .unwrap_or(false)
    }

    fn give_body_bytes(&self, host: IpAddr, bytes: usize) {
        let _ = self.hosts.update_sync(&host, |_, host_use| {
            host_use.body_bytes = host_use.body_bytes.saturating_sub(bytes);
        });
    }

    fn take_rejected_body(&self, host: IpAddr) -> bool {
        self.hosts
            .update_sync(&host, |_, host_use| {
                if host_use.rejected_bodies != 0 {
                    false
                } else {
                    host_use.rejected_bodies = 1;
                    true
                }
            })
            .unwrap_or(false)
    }

    fn give_rejected_body(&self, host: IpAddr) {
        let _ = self.hosts.update_sync(&host, |_, host_use| {
            host_use.rejected_bodies = host_use.rejected_bodies.saturating_sub(1);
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
    address: IpAddr,
}

impl AddressToken {
    /// The address the connection came from; the quotas count its host.
    pub(crate) fn address(&self) -> IpAddr {
        self.address
    }

    /// Takes `bytes` from the share of the host, or nothing when they do not fit.
    pub(crate) fn take_body_bytes(&self, bytes: usize) -> bool {
        self.owner.take_body_bytes(self.host, bytes)
    }

    /// Gives back what [`Self::take_body_bytes`] took.
    pub(crate) fn give_body_bytes(&self, bytes: usize) {
        self.owner.give_body_bytes(self.host, bytes);
    }

    /// Takes the single rejected-body slot of this address.
    pub(crate) fn take_rejected_body(&self) -> bool {
        self.owner.take_rejected_body(self.host)
    }

    /// Gives back the rejected-body slot of this address.
    pub(crate) fn give_rejected_body(&self) {
        self.owner.give_rejected_body(self.host);
    }
}

impl Drop for AddressToken {
    fn drop(&mut self) {
        self.owner.release(self.host, self.owner.window_number());
    }
}

/// Limit of requests that one verified key has in dispatch.
pub struct KeyAdmission {
    /// Changed only under its entry, never kept at zero.
    active: HashMap<String, usize, THasher>,
    limit: usize,
}

impl KeyAdmission {
    /// Creates the limit; at least one request per key is possible.
    pub fn new(limit: usize) -> Self {
        Self {
            active: HashMap::with_hasher(THasher::default()),
            limit: limit.max(1),
        }
    }

    /// Takes one slot of the key, `None` when all are in use.
    pub fn admit(self: &Arc<Self>, key_id: &str) -> Option<KeyToken> {
        let mut active = self.active.entry_sync(key_id.to_owned()).or_insert(0);
        if *active.get() >= self.limit {
            return None;
        }
        *active.get_mut() += 1;
        Some(KeyToken {
            owner: Arc::clone(self),
            key_id: key_id.to_owned(),
        })
    }

    /// Whether the map holds an entry for the key.
    #[cfg(test)]
    pub(super) fn tracks(&self, key_id: &str) -> bool {
        self.active.contains_sync(key_id)
    }
}

/// Slot of one dispatched request, given back on drop.
pub struct KeyToken {
    owner: Arc<KeyAdmission>,
    key_id: String,
}

impl Drop for KeyToken {
    fn drop(&mut self) {
        let _ = self
            .owner
            .active
            .remove_if_sync(self.key_id.as_str(), |active| {
                *active = active.saturating_sub(1);
                *active == 0
            });
    }
}
