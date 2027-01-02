//! Global cap on simultaneously-active connections.
//!
//! A simple atomic counter incremented at TCP-accept and decremented when
//! the per-connection task ends. RAII guard means we can't forget to
//! decrement on early exits (TLS handshake failure, slow-loris timeout,
//! handler panic — all clean up via Drop).
//!
//! Why **before** the TLS handshake: TLS itself costs ~5–10 ms of CPU per
//! connection. If the server is already at the cap, accepting a TCP
//! connection just to throw it away after the TLS work is wasteful and
//! plays into a DoS attacker's hand. We close the socket immediately
//! (TCP RST) and burn a single accept syscall instead.
//!
//! `try_acquire()` is non-blocking — it returns `None` rather than
//! waiting. The accept loop logs and drops the socket; the attacker's
//! retries see the same RST until the cap clears.

use std::net::{IpAddr, Ipv6Addr};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use dashmap::DashMap;
use shamir_collections::THasher;
use shamir_connect::server::lockout::host_of;
use tokio::sync::Notify;

/// Coarse IPv6 `/48` cap, as a multiple of the per-`/64` cap. Derived rather
/// than configured: the default per-`/64` cap of 100 gives 200 per `/48`
/// (20% of the default global cap of 1000 and under 25% of a 10,000 cap).
const IPV6_PREFIX48_MULTIPLIER: usize = 2;

/// Mask an IPv6 address down to its `/48` prefix.
fn prefix48_of(v6: Ipv6Addr) -> Ipv6Addr {
    Ipv6Addr::from(u128::from(v6) & (u128::MAX << 80))
}

/// Cap-tracker. Cheaply cloneable — wraps an `Arc<AtomicUsize>` and a
/// fixed maximum.
#[derive(Debug, Clone)]
pub struct ConnLimiter {
    active: Arc<AtomicUsize>,
    /// Connections holding a guard that has not yet been promoted by
    /// [`ConnGuard::promote`] (i.e. still unauthenticated).
    unauthenticated: Arc<AtomicUsize>,
    cap: usize,
    /// Every connection that holds a guard, counted even when `cap == 0`
    /// (unlimited), so shutdown can wait for the last connection to end.
    live: Arc<LiveConnections>,
}

/// Always-on count of live connections plus the wake-up for
/// [`ConnLimiter::wait_idle`].
#[derive(Debug, Default)]
struct LiveConnections {
    count: AtomicUsize,
    rejected: AtomicU64,
    rejected_per_ip: AtomicU64,
    idle: Notify,
}

impl ConnLimiter {
    /// New limiter with the given hard cap. `cap == 0` is treated as
    /// "no limit" (every `try_acquire` returns `Some`).
    pub fn new(cap: usize) -> Self {
        Self {
            active: Arc::new(AtomicUsize::new(0)),
            unauthenticated: Arc::new(AtomicUsize::new(0)),
            cap,
            live: Arc::new(LiveConnections::default()),
        }
    }

    /// Try to reserve a slot for one new connection. Returns `Some(guard)`
    /// on success — drop the guard to release the slot. Returns `None`
    /// when the cap is reached.
    ///
    /// Implementation note: we use a CAS-free `fetch_add` + rollback
    /// pattern. Two callers racing into the cap-1 slot can both increment
    /// (transiently exceed by 1), then one rolls back. Worst case: the
    /// counter briefly shows `cap + N` for a few μs. Acceptable: the cap
    /// is a coarse DoS shield, not a precise resource accountant.
    pub fn try_acquire(&self) -> Option<ConnGuard> {
        if self.cap == 0 {
            // No cap configured — return a guard that only tracks liveness
            // so callers can pretend the limiter is always "on".
            self.live.count.fetch_add(1, Ordering::AcqRel);
            return Some(ConnGuard {
                limiter: self.clone(),
                active: false,
                unauthenticated: false,
            });
        }
        let prev = self.active.fetch_add(1, Ordering::Relaxed);
        if prev >= self.cap {
            self.active.fetch_sub(1, Ordering::Relaxed);
            let refused = self.live.rejected.fetch_add(1, Ordering::Relaxed) + 1;
            // Doubling steps: visible at once, never a flood.
            if refused.is_power_of_two() {
                tracing::warn!(
                    cap = self.cap,
                    refused,
                    "max_active_connections reached, refusing connections"
                );
            }
            None
        } else {
            self.live.count.fetch_add(1, Ordering::AcqRel);
            Some(ConnGuard {
                limiter: self.clone(),
                active: true,
                unauthenticated: false,
            })
        }
    }

    /// Try to reserve a slot for one new connection that has not yet
    /// authenticated. Unauthenticated connections are capped at
    /// [`Self::unauthenticated_cap`] so silent pre-login sockets cannot
    /// starve logged-in clients of the global budget. The guard must be
    /// promoted via [`ConnGuard::promote`] once authentication succeeds;
    /// if it is dropped first, both the unauthenticated slot and the global
    /// slot are released.
    pub fn try_acquire_unauthenticated(&self) -> Option<ConnGuard> {
        if self.cap == 0 {
            // No cap configured — same no-op semantics as `try_acquire`.
            self.live.count.fetch_add(1, Ordering::AcqRel);
            return Some(ConnGuard {
                limiter: self.clone(),
                active: false,
                unauthenticated: false,
            });
        }
        let unauth_cap = self.unauthenticated_cap();
        let prev_unauth = self.unauthenticated.fetch_add(1, Ordering::Relaxed);
        if prev_unauth >= unauth_cap {
            self.unauthenticated.fetch_sub(1, Ordering::Relaxed);
            let refused = self.live.rejected.fetch_add(1, Ordering::Relaxed) + 1;
            if refused.is_power_of_two() {
                tracing::warn!(
                    cap = unauth_cap,
                    refused,
                    "max unauthenticated connections reached, refusing connections"
                );
            }
            return None;
        }
        let prev = self.active.fetch_add(1, Ordering::Relaxed);
        if prev >= self.cap {
            self.active.fetch_sub(1, Ordering::Relaxed);
            self.unauthenticated.fetch_sub(1, Ordering::Relaxed);
            let refused = self.live.rejected.fetch_add(1, Ordering::Relaxed) + 1;
            if refused.is_power_of_two() {
                tracing::warn!(
                    cap = self.cap,
                    refused,
                    "max_active_connections reached, refusing connections"
                );
            }
            return None;
        }
        self.live.count.fetch_add(1, Ordering::AcqRel);
        Some(ConnGuard {
            limiter: self.clone(),
            active: true,
            unauthenticated: true,
        })
    }

    /// Current count of unauthenticated connections. Cheap atomic load.
    pub fn unauthenticated(&self) -> usize {
        self.unauthenticated.load(Ordering::Relaxed)
    }

    /// Cap on unauthenticated connections derived from the global cap:
    /// `0` when the global cap is unlimited, otherwise half (minimum 1),
    /// leaving at least half the places for authenticated connections.
    pub fn unauthenticated_cap(&self) -> usize {
        if self.cap == 0 {
            0
        } else {
            (self.cap / 2).max(1)
        }
    }

    /// Current count of active connections. Cheap atomic load.
    pub fn active(&self) -> usize {
        self.active.load(Ordering::Relaxed)
    }

    /// Configured hard cap (or 0 if unlimited).
    pub fn cap(&self) -> usize {
        self.cap
    }

    /// Connections currently holding a guard, regardless of the cap.
    pub fn live(&self) -> usize {
        self.live.count.load(Ordering::Acquire)
    }

    /// Total acquisitions refused by this limiter's global cap, shared across clones.
    pub fn rejected_total(&self) -> u64 {
        self.live.rejected.load(Ordering::Relaxed)
    }

    /// The per-IP cap whose refusals this limiter counts.
    pub fn per_ip(&self, cap: usize) -> PerIpLimiter {
        PerIpLimiter {
            live: Arc::clone(&self.live),
            ..PerIpLimiter::new(cap)
        }
    }

    /// Total acquisitions refused by the per-IP cap of [`Self::per_ip`].
    pub fn rejected_per_ip_total(&self) -> u64 {
        self.live.rejected_per_ip.load(Ordering::Relaxed)
    }

    /// Resolve once no connection holds a guard. Used by shutdown, after the
    /// accept loops stopped and the connection tasks were told to end.
    pub async fn wait_idle(&self) {
        loop {
            let notified = self.live.idle.notified();
            tokio::pin!(notified);
            // Register for the wake-up BEFORE the check, so a guard dropped in
            // between cannot be missed.
            notified.as_mut().enable();
            if self.live.count.load(Ordering::Acquire) == 0 {
                return;
            }
            notified.await;
        }
    }
}

/// RAII guard for one occupied connection slot. `Drop` decrements the
/// counter — guaranteed to fire even on panic.
pub struct ConnGuard {
    limiter: ConnLimiter,
    active: bool,
    /// True while this guard still counts against the unauthenticated cap.
    unauthenticated: bool,
}

impl ConnGuard {
    /// Mark this connection as authenticated, freeing its slot under the
    /// unauthenticated cap. The global slot stays held. Idempotent.
    pub fn promote(&mut self) {
        if self.unauthenticated {
            self.unauthenticated = false;
            self.limiter.unauthenticated.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        if self.unauthenticated {
            self.limiter.unauthenticated.fetch_sub(1, Ordering::Relaxed);
        }
        if self.active {
            self.limiter.active.fetch_sub(1, Ordering::Relaxed);
        }
        if self.limiter.live.count.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.limiter.live.idle.notify_waiters();
        }
    }
}

// ============================================================================
// Per-IP connection cap — companion to the global `ConnLimiter`.
//
// Audit §2a / top-5 #4: the global cap alone lets a SINGLE attacker IP
// occupy an unbounded fraction of `max_active_connections` (default 10000)
// with slow-loris sockets, starving every legitimate client. This limiter
// bounds the number of in-flight (pre-handshake + post-handshake)
// connections from one source IP.
//
// Design (per CLAUDE.md concurrency ideology):
//   * Backing store: `DashMap<IpAddr, AtomicUsize, THasher>` — sharded
//     locks, workspace-default `FxHasher`. NOT `std::sync::Mutex`.
//   * Counter is an `AtomicUsize` INSIDE the value. `try_acquire`'s CAS
//     retry loop reads/writes it through the `entry()` `RefMut` borrow,
//     so — despite an earlier version of this comment claiming
//     otherwise (F-2, #1077) — the shard's write lock IS held for the
//     ENTIRE `try_acquire` critical section, not released early. This
//     is deliberate, not an oversight: it fully serializes `try_acquire`
//     against `release()`'s `get_mut` + remove-if-zero on the SAME IP
//     (same shard key), closing the exact TOCTOU race #1073 found in
//     `CursorRegistry::register` (an outstanding `Arc<AtomicUsize>`
//     clone taken AFTER dropping the shard guard can race a concurrent
//     removal's "is it still zero" check, since a raw CAS on an escaped
//     Arc is invisible to the map's locking). A future perf pass that
//     wants to shrink this critical section MUST re-verify against that
//     exact race before dropping the guard early — see `try_acquire`'s
//     doc comment.
//   * RAII guard with `Drop` — same pattern as `ConnGuard`, so every
//     early-exit path (panic, TLS failure, timeout) releases automatically.
//   * Map-bounded: the guard's `Drop` removes the entry when the count
//     falls to 0, so the map doesn't grow unboundedly across distinct
//     historical IPs. (Removing under the shard lock is safe and cheap —
//     a concurrent `try_acquire` for the same IP that missed this entry
//     simply re-inserts it.)
// ============================================================================

/// Per-IP cap-tracker. Cheaply cloneable — wraps an `Arc<DashMap<…>>` and
/// a fixed per-IP maximum. Constructed once at boot alongside
/// [`ConnLimiter`] and shared across every listener.
#[derive(Debug, Clone)]
pub struct PerIpLimiter {
    counts: Arc<DashMap<IpAddr, AtomicUsize, THasher>>,
    prefix48_counts: Arc<DashMap<Ipv6Addr, AtomicUsize, THasher>>,
    cap: usize,
    live: Arc<LiveConnections>,
}

impl PerIpLimiter {
    /// New limiter with the given per-IP hard cap. `cap == 0` is treated
    /// as "no per-IP limit" (every `try_acquire` returns `Some`, no map
    /// entries are ever created) — mirroring [`ConnLimiter::new`]'s
    /// convention.
    pub fn new(cap: usize) -> Self {
        Self {
            counts: Arc::new(DashMap::with_hasher(THasher::default())),
            prefix48_counts: Arc::new(DashMap::with_hasher(THasher::default())),
            cap,
            live: Arc::new(LiveConnections::default()),
        }
    }

    /// Try to reserve a per-IP slot for one new connection from `ip`, counted
    /// per host ([`host_of`]).
    /// Returns `Some(guard)` on success — drop the guard to release the
    /// slot. Returns `None` when this IP is already at its cap.
    ///
    /// The counter lives in an `AtomicUsize` inside the map value. The CAS
    /// retry loop below borrows it from the `entry()` `RefMut`, so it DOES
    /// hold the DashMap shard's write lock for the whole loop, not just for
    /// `entry().or_insert_with()`'s slot resolution — a prior version of
    /// this comment claimed the lock was released early, which was false
    /// (F-2, #1077). Do NOT "fix" this by cloning the counter into an owned
    /// handle and dropping the `entry` guard early: that is the exact shape
    /// of the race #1073 found in `CursorRegistry::register` (see the
    /// module-level design comment above for why holding the guard here is
    /// what keeps `try_acquire` safely serialized against `release()`'s
    /// remove-if-zero on the same IP).
    pub fn try_acquire(&self, ip: IpAddr) -> Option<PerIpGuard> {
        if self.cap == 0 {
            // No per-IP cap configured — no-op guard (no map entry created).
            return Some(PerIpGuard {
                limiter: self.clone(),
                ip: None,
                prefix48: None,
            });
        }
        let ip = host_of(ip);

        // Materialise the per-IP atomic if this is the first connection
        // from `ip`. `entry()` always takes the shard's WRITE lock (it must
        // be able to insert), whether or not the key turns out to already
        // be present — and `entry` is held past this point, through the CAS
        // loop below, until `try_acquire` returns (see the doc comment
        // above and the module-level design comment for why).
        let entry = self.counts.entry(ip).or_insert_with(|| AtomicUsize::new(0));
        let counter = entry.value();

        // CAS loop on the atomic — bail out if at cap.
        let mut current = counter.load(Ordering::Relaxed);
        loop {
            if current >= self.cap {
                let refused = self.live.rejected_per_ip.fetch_add(1, Ordering::Relaxed) + 1;
                if refused.is_power_of_two() {
                    tracing::warn!(
                        %ip,
                        cap = self.cap,
                        refused,
                        "max_active_connections_per_ip reached, refusing connections \
                         (clients behind one proxy or NAT share this address)"
                    );
                }
                return None;
            }
            match counter.compare_exchange_weak(
                current,
                current + 1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
        // The host slot is taken; release the shard guard before touching
        // the coarser map so the two locks are never nested.
        drop(entry);

        if let IpAddr::V6(v6) = ip {
            let prefix48 = prefix48_of(v6);
            let prefix_cap = self.ipv6_prefix48_cap();
            let prefix_entry = self
                .prefix48_counts
                .entry(prefix48)
                .or_insert_with(|| AtomicUsize::new(0));
            let prefix_counter = prefix_entry.value();
            let mut current = prefix_counter.load(Ordering::Relaxed);
            loop {
                if current >= prefix_cap {
                    let refused = self.live.rejected_per_ip.fetch_add(1, Ordering::Relaxed) + 1;
                    if refused.is_power_of_two() {
                        tracing::warn!(
                            %prefix48,
                            cap = prefix_cap,
                            refused,
                            "max_active_connections_per_ip reached for IPv6 /48 prefix, \
                             refusing connections"
                        );
                    }
                    drop(prefix_entry);
                    self.release_host(ip);
                    return None;
                }
                match prefix_counter.compare_exchange_weak(
                    current,
                    current + 1,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(actual) => current = actual,
                }
            }
            return Some(PerIpGuard {
                limiter: self.clone(),
                ip: Some(ip),
                prefix48: Some(prefix48),
            });
        }

        Some(PerIpGuard {
            limiter: self.clone(),
            ip: Some(ip),
            prefix48: None,
        })
    }

    /// Current count of active connections from `ip`. Cheap atomic load
    /// (0 if the IP has never been seen).
    pub fn active(&self, ip: IpAddr) -> usize {
        if self.cap == 0 {
            return 0;
        }
        self.counts
            .get(&host_of(ip))
            .map(|e| e.value().load(Ordering::Relaxed))
            .unwrap_or(0)
    }

    /// Configured per-IP hard cap (or 0 if unlimited).
    pub fn cap(&self) -> usize {
        self.cap
    }

    /// Coarse cap for one IPv6 `/48` prefix, as a multiple of the per-host
    /// cap (or 0 if unlimited).
    pub fn ipv6_prefix48_cap(&self) -> usize {
        self.cap.saturating_mul(IPV6_PREFIX48_MULTIPLIER)
    }

    /// Current count of active connections in the IPv6 `/48` prefix of `ip`
    /// (0 if unlimited, IPv4, or the prefix has never been seen).
    pub fn active_prefix48(&self, ip: IpAddr) -> usize {
        if self.cap == 0 {
            return 0;
        }
        match host_of(ip) {
            IpAddr::V6(v6) => self
                .prefix48_counts
                .get(&prefix48_of(v6))
                .map(|e| e.value().load(Ordering::Relaxed))
                .unwrap_or(0),
            IpAddr::V4(_) => 0,
        }
    }

    /// Decrement the per-IP counter, and prune the map entry if it falls
    /// back to 0 — keeps the map bounded across distinct historical IPs.
    /// Called by `PerIpGuard::drop`.
    fn release_host(&self, ip: IpAddr) {
        // `entry()` gives us a write lock on the shard; we decrement and
        // remove-if-zero atomically with respect to other callers on the
        // SAME IP. A concurrent `try_acquire` for this IP that arrived
        // before this remove sees the decremented count; one that arrives
        // after the remove simply re-inserts a fresh `0` entry.
        if let Some(mut entry) = self.counts.get_mut(&ip) {
            let counter = entry.value_mut();
            let prev = counter.fetch_sub(1, Ordering::Relaxed);
            if prev <= 1 {
                // This decrement brings the count to 0 (or below —
                // defensive against double-release bugs). Drop the shard
                // entry so the map doesn't accumulate stale zero-count
                // IPs. We drop the `entry` guard first to avoid holding
                // the shard lock across `remove`.
                drop(entry);
                self.counts
                    .remove_if(&ip, |_, v| v.load(Ordering::Relaxed) == 0);
            }
        }
    }

    /// Decrement the `/48` prefix counter, and prune the map entry if it
    /// falls back to 0. Called by `PerIpGuard::drop`.
    fn release_prefix48(&self, prefix48: Ipv6Addr) {
        if let Some(mut entry) = self.prefix48_counts.get_mut(&prefix48) {
            let counter = entry.value_mut();
            let prev = counter.fetch_sub(1, Ordering::Relaxed);
            if prev <= 1 {
                drop(entry);
                self.prefix48_counts
                    .remove_if(&prefix48, |_, v| v.load(Ordering::Relaxed) == 0);
            }
        }
    }
}

/// RAII guard for one occupied per-IP connection slot. `Drop` decrements
/// the per-IP counter (and prunes the entry at 0) — guaranteed to fire
/// even on panic. `ip == None` means "no per-IP cap configured" and Drop
/// is a no-op.
pub struct PerIpGuard {
    limiter: PerIpLimiter,
    ip: Option<IpAddr>,
    prefix48: Option<Ipv6Addr>,
}

impl Drop for PerIpGuard {
    fn drop(&mut self) {
        if let Some(prefix48) = self.prefix48 {
            self.limiter.release_prefix48(prefix48);
        }
        if let Some(ip) = self.ip {
            self.limiter.release_host(ip);
        }
    }
}
