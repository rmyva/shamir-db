//! Per-subnet rate limiting for `auth_init` (spec §8 + §8.6 NORMATIVE).
//!
//! Caps the rate of new authentication attempts to defend against
//! distributed credential-stuffing / enumeration attacks. Independent of
//! the lockout subsystem (which is per-pair, post-failure); this module
//! gates the very first request from a subnet **before** Argon2id is even
//! considered.
//!
//! ## Constants (per spec §8 table)
//!
//! - `RATE_LIMIT_AUTH_INIT_PER_SECOND = 10/sec` (token bucket).
//! - Subnet granularity: `/24 IPv4` or `/64 IPv6` (same as lockout).
//!
//! ## Restart warmup window (spec §8.6 NORMATIVE)
//!
//! In the first 60 seconds after server start, the rate is divided by 4
//! (= 2.5/sec) until in-memory state warms up from persisted snapshots.
//! Closes the restart-replay window for distributed attackers who would
//! otherwise burst-replay collected probes against a freshly-restarted
//! server with empty rate-limit / lockout state.
//!
//! ## Algorithm
//!
//! Token bucket per subnet, refilled at the configured rate. Each request
//! consumes one token; if the bucket is empty the request is rejected
//! (spec §14.4).
//!
//! Pluggable [`RateLimiter`] trait so production can back state with
//! durable storage (per spec IMPL §1.3); reference [`InMemoryRateLimiter`]
//! is fine for single-node deployments where some warmup-window drift on
//! restart is acceptable (the warmup itself defends).
//!
//! ## Snapshot persistence
//!
//! [`InMemoryRateLimiter::with_snapshot_sink`] installs a
//! [`RateLimitSnapshotSink`] (mirroring the lockout subsystem's
//! `LockoutSnapshotSink`) that is consulted on construction to rehydrate
//! the per-subnet token buckets and is later driven by a periodic task
//! (typically the SAME 60s task that snapshots lockout — see
//! `shamir-server::server`) that calls
//! [`InMemoryRateLimiter::persist_snapshot`]. The serialised form is a
//! [`RateLimitSnapshot`] value with stable serde shape; the sink backend
//! (redb, file, ...) is the embedder's choice.
//!
//! ### Rehydration of TIME-DEPENDENT buckets (security note)
//!
//! Token buckets refill against elapsed wall-clock. A naive restore that
//! preserved each bucket's `last_refill_at_ns` from snapshot time would,
//! on the first post-restart `check`, see a huge `elapsed` (= downtime +
//! uptime-since-boot) and refill every bucket to FULL — handing an
//! attacker free tokens for the entire downtime. That is the INSECURE
//! direction.
//!
//! Instead [`InMemoryRateLimiter::with_snapshot`] restores `micro_tokens`
//! verbatim (so a depleted/throttled subnet stays throttled across the
//! restart) but RESETS every bucket's `last_refill_at_ns` to the fresh
//! boot time. The downtime is therefore treated as "no refill happened" —
//! conservative, the SECURE direction: an attacker gains no free refill by
//! inducing a restart. Normal refill logic then catches up from boot. The
//! spec §8.6 warmup window (rate /4 for the first 60s) layers additional
//! defence on top during exactly this recovery interval.

use crate::common::time::{ns, UnixNanos};
use crate::server::lockout::Subnet;
use dashmap::mapref::entry::Entry;
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

/// Spec §8 table: 10 auth_init / sec per subnet.
pub const RATE_LIMIT_AUTH_INIT_PER_SECOND: u32 = 10;
/// Maximum number of subnet buckets retained by the in-memory limiter.
pub const MAX_TRACKED_SUBNETS: usize = 8192;
/// A single IPv6 /48 cannot consume more than 1/16 of the global slots.
const MAX_IPV6_SUBNETS_PER_48: usize = 512;
/// Shortest gap between two on-demand sweeps of refilled buckets. A refused
/// admission never scans the table more often than this, so a flood of new
/// subnets costs at most ten sweeps a second.
const RECLAIM_MIN_INTERVAL_NS: u64 = ns::SECOND / 10;
/// Spec §8.6 warmup divisor.
pub const WARMUP_DIVISOR: u32 = 4;
/// Spec §8.6 warmup window.
pub const WARMUP_WINDOW_NS: u64 = 60 * ns::SECOND;

/// Decision returned by [`RateLimiter::check`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateDecision {
    /// Request is permitted; the bucket has been debited.
    Allowed,
    /// Request rejected. The server closes the connection without a reply;
    /// `retry_after` (in seconds, rounded up) goes to its log.
    RateLimited {
        /// Seconds until at least one more token is available.
        retry_after_secs: u32,
    },
}

/// Per-subnet token-bucket rate limiter for `auth_init`.
pub trait RateLimiter: Send + Sync {
    /// Check + consume one token for `subnet` at `now_ns`. Honors the spec
    /// §8.6 warmup window if `now_ns < startup_at_ns + WARMUP_WINDOW_NS`.
    fn check(&self, subnet: Subnet, now_ns: u64) -> RateDecision;

    /// Background GC: drop bucket entries with no activity for >5 min.
    fn gc(&self, now_ns: u64);
}

/// Serialisable point-in-time copy of all per-subnet token buckets, used
/// by [`RateLimitSnapshotSink`] for durable persistence across restarts
/// (mirrors the lockout subsystem's `LockoutSnapshot`).
///
/// The wire format is `serde`-tagged so future revisions can add fields
/// without breaking deserialisation. Note: `startup_at_ns` is deliberately
/// NOT carried — the §8.6 warmup anchor is re-armed from the fresh boot
/// instant on restore (see [`InMemoryRateLimiter::with_snapshot`]).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RateLimitSnapshot {
    /// Per-subnet bucket state (`subnet -> (micro_tokens, last_refill_at_ns)`).
    pub buckets: Vec<(Subnet, BucketState)>,
    /// Wall-clock at which the snapshot was taken (unix nanos). Used by the
    /// loader to apply the same idle-GC cutoff that would have applied at
    /// capture time.
    pub captured_at_ns: u64,
}

/// Backend that materialises [`RateLimitSnapshot`]s. The embedder picks the
/// concrete adapter (redb, file, ...); shamir-connect itself stays free of
/// storage dependencies.
///
/// Implementations MUST be idempotent: calling [`Self::save`] with the same
/// snapshot twice is allowed. [`Self::load`] returns `Ok(None)` when there
/// is no prior snapshot (e.g. a fresh data dir).
pub trait RateLimitSnapshotSink: Send + Sync {
    /// Persist `snapshot` durably. Errors are returned to the caller so the
    /// periodic task can log them; the in-memory state is never dropped on
    /// failure.
    fn save(&self, snapshot: &RateLimitSnapshot) -> Result<(), RateLimitSnapshotError>;

    /// Load the most-recent snapshot if one exists. `Ok(None)` for a
    /// brand-new store.
    fn load(&self) -> Result<Option<RateLimitSnapshot>, RateLimitSnapshotError>;
}

/// Error type returned by [`RateLimitSnapshotSink`] implementations.
#[derive(Debug, thiserror::Error)]
pub enum RateLimitSnapshotError {
    /// Underlying storage refused the read/write (disk full, permission
    /// denied, fsync failure, etc.).
    #[error("storage: {0}")]
    Storage(String),
    /// Encoding / decoding failure — usually a malformed prior snapshot
    /// after a format change. Treated as "no snapshot" by the loader.
    #[error("encoding: {0}")]
    Encoding(String),
}

/// In-memory token-bucket rate limiter.
///
/// State per subnet: `(tokens_remaining, last_refill_at_ns)`. Refill rate
/// is `RATE_LIMIT_AUTH_INIT_PER_SECOND` (or `/4` during warmup).
/// `FxHasher` for small fixed-size Subnet keys ([u8;3] for IPv4 /24,
/// [u8;8] for IPv6 /64). Reject unseen subnets at capacity rather
/// than evicting active throttling state.
type SubnetHasher = std::hash::BuildHasherDefault<rustc_hash::FxHasher>;

/// Token-bucket rate limiter keyed by client subnet.
///
/// Optionally backed by a [`RateLimitSnapshotSink`] for durable
/// persistence across restarts; see
/// [`Self::with_snapshot_sink`] / [`Self::persist_snapshot`].
pub struct InMemoryRateLimiter {
    buckets: DashMap<Subnet, BucketState, SubnetHasher>,
    /// Always lock the bucket shard before the /48 shard, including during GC.
    ipv6_parents: DashMap<[u8; 6], usize, SubnetHasher>,
    /// Includes pending inserts. DashMap publishes the buckets, not this counter.
    tracked: AtomicUsize,
    /// Time of the last on-demand sweep of refilled buckets; `0` = never.
    last_reclaim_ns: AtomicU64,
    /// Wall-clock at server-process start. Used to detect warmup window.
    startup_at_ns: u64,
    /// Configured base rate (tokens per second per subnet). Defaults to
    /// [`RATE_LIMIT_AUTH_INIT_PER_SECOND`]. The §8.6 warmup divisor is
    /// applied on top during the first 60 s.
    rate_per_sec: u32,
    /// Optional durable backend. `None` for in-memory-only deployments
    /// (default and most tests).
    snapshot_sink: Option<Arc<dyn RateLimitSnapshotSink>>,
}

/// Per-subnet token-bucket state. Public only so it can appear in the
/// serialisable [`RateLimitSnapshot`]; fields are crate-internal.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct BucketState {
    /// Tokens currently in the bucket (fixed-point: tokens × 1e9).
    /// Stored scaled so we can do sub-token refill without floats.
    pub(crate) micro_tokens: u64,
    /// Last refill timestamp.
    pub(crate) last_refill_at_ns: u64,
}

impl BucketState {
    /// Capacity in scaled units (= burst limit × 1e9).
    /// We allow burst of 1 second's worth of tokens.
    const fn capacity_at_rate(rate_per_sec: u32) -> u64 {
        (rate_per_sec as u64) * 1_000_000_000
    }
}

impl InMemoryRateLimiter {
    /// New limiter with the default rate ([`RATE_LIMIT_AUTH_INIT_PER_SECOND`]);
    /// `startup_at_ns` should be `UnixNanos::now()` at server boot.
    pub fn new(startup_at_ns: u64) -> Self {
        Self::with_rate(startup_at_ns, RATE_LIMIT_AUTH_INIT_PER_SECOND)
    }

    /// New limiter with an explicit base rate. `startup_at_ns` should be
    /// `UnixNanos::now()` at server boot.
    ///
    /// Zero-rate construction is explicitly DEFINED (RV-CONNECT-064F9FE7),
    /// not a soft-degenerate mode: `rate_per_sec == 0` would make the token
    /// bucket capacity zero (`rate × 1e9`), underflowing the full-bucket
    /// initializer and throttling every request forever. A zero rate is
    /// therefore clamped to [`RATE_LIMIT_AUTH_INIT_PER_SECOND`] — a
    /// configuration typo can never disable the limiter's capacity math.
    pub fn with_rate(startup_at_ns: u64, rate_per_sec: u32) -> Self {
        let rate_per_sec = if rate_per_sec == 0 {
            RATE_LIMIT_AUTH_INIT_PER_SECOND
        } else {
            rate_per_sec
        };
        Self {
            buckets: DashMap::with_hasher(SubnetHasher::default()),
            ipv6_parents: DashMap::with_hasher(SubnetHasher::default()),
            tracked: AtomicUsize::new(0),
            last_reclaim_ns: AtomicU64::new(0),
            startup_at_ns,
            rate_per_sec,
            snapshot_sink: None,
        }
    }

    /// Create a limiter from an explicit snapshot, anchored at a FRESH
    /// `startup_at_ns` (the new boot instant). The §8.6 warmup window is
    /// re-armed from `startup_at_ns`, and every restored bucket's
    /// `last_refill_at_ns` is reset to `startup_at_ns` so the downtime
    /// grants no free refill (see module docs — the secure direction).
    /// `micro_tokens` are restored verbatim, preserving each subnet's
    /// depletion level across the restart.
    ///
    /// Buckets that were already GC-eligible at snapshot time (idle >5 min)
    /// are discarded, matching what [`RateLimiter::gc`] would have produced.
    pub fn with_snapshot(snapshot: RateLimitSnapshot, startup_at_ns: u64) -> Self {
        let mut limiter = Self::new(startup_at_ns);
        limiter.rehydrate(snapshot, startup_at_ns);
        limiter
    }

    /// Create a limiter backed by `sink`, anchored at a fresh
    /// `startup_at_ns`. On construction the sink is consulted for a prior
    /// snapshot and the limiter is rehydrated from it (errors are logged at
    /// `warn` and the limiter starts empty).
    ///
    /// Subsequent calls to [`Self::persist_snapshot`] write through the
    /// same sink.
    pub fn with_snapshot_sink(sink: Arc<dyn RateLimitSnapshotSink>, startup_at_ns: u64) -> Self {
        Self::with_snapshot_sink_and_rate(sink, startup_at_ns, RATE_LIMIT_AUTH_INIT_PER_SECOND)
    }

    /// Create a limiter backed by `sink`, anchored at a fresh
    /// `startup_at_ns`, with an explicit base rate.
    ///
    /// Zero-rate construction is explicitly DEFINED (RV-CONNECT-064F9FE7):
    /// `rate_per_sec == 0` is clamped to [`RATE_LIMIT_AUTH_INIT_PER_SECOND`],
    /// matching [`Self::with_rate`].
    pub fn with_snapshot_sink_and_rate(
        sink: Arc<dyn RateLimitSnapshotSink>,
        startup_at_ns: u64,
        rate_per_sec: u32,
    ) -> Self {
        let rate_per_sec = if rate_per_sec == 0 {
            RATE_LIMIT_AUTH_INIT_PER_SECOND
        } else {
            rate_per_sec
        };
        let mut limiter = Self {
            buckets: DashMap::with_hasher(SubnetHasher::default()),
            ipv6_parents: DashMap::with_hasher(SubnetHasher::default()),
            tracked: AtomicUsize::new(0),
            last_reclaim_ns: AtomicU64::new(0),
            startup_at_ns,
            rate_per_sec,
            snapshot_sink: Some(sink.clone()),
        };
        match sink.load() {
            Ok(Some(snap)) => limiter.rehydrate(snap, startup_at_ns),
            Ok(None) => {}
            Err(e) => {
                log::warn!("rate-limit snapshot load failed; starting empty: {e}");
            }
        }
        limiter
    }

    /// Number of distinct subnets currently tracked.
    pub fn tracked_subnets(&self) -> usize {
        self.tracked.load(Ordering::Relaxed)
    }

    /// Capture a point-in-time copy of every bucket for the snapshot path.
    /// Holds map shards only long enough to clone `(key, value)` pairs; no
    /// locks are held across an `.await` (this is a synchronous function).
    ///
    /// Legacy wrapper; panicking clock read.
    ///
    /// # Panics
    /// Panics when the system clock is invalid.
    pub fn snapshot(&self) -> RateLimitSnapshot {
        let captured_at_ns = UnixNanos::now().as_u64();
        let mut buckets = Vec::with_capacity(self.tracked_subnets());
        for entry in self.buckets.iter() {
            buckets.push((*entry.key(), *entry.value()));
        }
        RateLimitSnapshot {
            buckets,
            captured_at_ns,
        }
    }

    /// Persist the current limiter via the installed
    /// [`RateLimitSnapshotSink`]. Returns `Ok(false)` when no sink is
    /// installed (in-memory-only mode); `Ok(true)` after a successful
    /// write. Errors are propagated so the caller can log and rate-limit.
    pub fn persist_snapshot(&self) -> Result<bool, RateLimitSnapshotError> {
        let Some(sink) = self.snapshot_sink.as_ref() else {
            return Ok(false);
        };
        let snap = self.snapshot();
        sink.save(&snap)?;
        Ok(true)
    }

    fn ipv6_parent(subnet: Subnet) -> Option<[u8; 6]> {
        match subnet {
            Subnet::V4(_) => None,
            Subnet::V6([a, b, c, d, e, f, _, _]) => Some([a, b, c, d, e, f]),
        }
    }

    fn reserve_global(&self) -> bool {
        self.tracked
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < MAX_TRACKED_SUBNETS).then_some(n + 1)
            })
            .is_ok()
    }

    // Called only under a vacant bucket guard. DashMap entry can grow a shard,
    // so check existing parents without allocating and reserve before insertion.
    fn reserve_bucket(&self, subnet: Subnet) -> bool {
        let Some(key) = Self::ipv6_parent(subnet) else {
            return self.reserve_global();
        };
        if let Some(mut count) = self.ipv6_parents.get_mut(&key) {
            if *count >= MAX_IPV6_SUBNETS_PER_48 || !self.reserve_global() {
                return false;
            }
            *count += 1;
            return true;
        }
        if !self.reserve_global() {
            return false;
        }
        // Another bucket shard may have created and filled this parent meanwhile.
        let mut count = self.ipv6_parents.entry(key).or_insert(0);
        if *count >= MAX_IPV6_SUBNETS_PER_48 {
            self.tracked.fetch_sub(1, Ordering::Relaxed);
            return false;
        }
        *count += 1;
        true
    }

    /// Remove every bucket `keep` rejects, keeping both counters consistent.
    /// Locks a bucket shard and then the /48 shard, as every other path does.
    fn retain_buckets(&self, mut keep: impl FnMut(&BucketState) -> bool) {
        let mut removed = 0;
        self.buckets.retain(|subnet, b| {
            if keep(b) {
                return true;
            }
            if let Some(key) = Self::ipv6_parent(*subnet) {
                self.ipv6_parents.remove_if_mut(&key, |_, count| {
                    *count -= 1;
                    *count == 0
                });
            }
            removed += 1;
            false
        });
        self.tracked.fetch_sub(removed, Ordering::Relaxed);
    }

    /// Whether admitting `subnet` would hit the global or the per-/48 limit.
    /// An unguarded hint: a wrong answer costs one extra sweep or one refusal.
    fn room_is_short(&self, subnet: Subnet) -> bool {
        self.tracked.load(Ordering::Relaxed) >= MAX_TRACKED_SUBNETS
            || Self::ipv6_parent(subnet).is_some_and(|key| {
                self.ipv6_parents
                    .get(&key)
                    .is_some_and(|count| *count >= MAX_IPV6_SUBNETS_PER_48)
            })
    }

    /// Forget the buckets that have refilled to full capacity: they limit
    /// nothing, so dropping them loses no protection. At most one sweep runs
    /// per [`RECLAIM_MIN_INTERVAL_NS`]; in between, a full table refuses new
    /// subnets as before. Must be called with no bucket guard held (the sweep
    /// locks every shard).
    fn reclaim_refilled(&self, now_ns: u64, rate: u32, capacity: u64) {
        let prior = self.last_reclaim_ns.load(Ordering::Relaxed);
        if prior != 0 && now_ns < prior.saturating_add(RECLAIM_MIN_INTERVAL_NS) {
            return;
        }
        if self
            .last_reclaim_ns
            .compare_exchange(prior, now_ns, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        self.retain_buckets(|b| {
            let elapsed = now_ns.saturating_sub(b.last_refill_at_ns);
            let refill = elapsed.saturating_mul(rate as u64);
            b.micro_tokens.saturating_add(refill) < capacity
        });
    }

    /// Load buckets from `snapshot`, discarding idle ones and resetting
    /// every surviving bucket's `last_refill_at_ns` to `boot_at_ns` so the
    /// downtime grants no free refill. Idempotent; existing in-memory state
    /// is REPLACED (this is only called from constructors).
    fn rehydrate(&mut self, snapshot: RateLimitSnapshot, boot_at_ns: u64) {
        // Use the snapshot's own clock for the GC freshness decision so the
        // result matches what `gc` would have produced at capture time.
        let cutoff = snapshot.captured_at_ns.saturating_sub(5 * ns::MINUTE);
        self.buckets.clear();
        self.ipv6_parents.clear();
        *self.tracked.get_mut() = 0;
        for (subnet, mut bucket) in snapshot.buckets {
            if self.tracked_subnets() == MAX_TRACKED_SUBNETS {
                break;
            }
            if bucket.last_refill_at_ns < cutoff {
                continue; // would already have been GC'd at capture time
            }
            // Conservative restore: keep the depleted token level but
            // re-anchor refill to the fresh boot instant (no free refill
            // across downtime — see module docs).
            bucket.last_refill_at_ns = boot_at_ns;
            match self.buckets.entry(subnet) {
                Entry::Occupied(mut entry) => *entry.get_mut() = bucket,
                Entry::Vacant(entry) => {
                    if self.reserve_bucket(subnet) {
                        entry.insert(bucket);
                    }
                }
            }
        }
    }

    /// Effective rate at `now_ns`: full rate normally, `/WARMUP_DIVISOR`
    /// during the warmup window.
    pub fn effective_rate_per_sec(&self, now_ns: u64) -> u32 {
        if now_ns < self.startup_at_ns.saturating_add(WARMUP_WINDOW_NS) {
            (self.rate_per_sec / WARMUP_DIVISOR).max(1)
        } else {
            self.rate_per_sec
        }
    }
}

impl RateLimiter for InMemoryRateLimiter {
    fn check(&self, subnet: Subnet, now_ns: u64) -> RateDecision {
        let rate = self.effective_rate_per_sec(now_ns);
        let capacity = BucketState::capacity_at_rate(rate);

        if self.room_is_short(subnet) && !self.buckets.contains_key(&subnet) {
            self.reclaim_refilled(now_ns, rate, capacity);
        }

        match self.buckets.entry(subnet) {
            Entry::Occupied(mut entry) => {
                let b = entry.get_mut();
                // Refill: tokens += elapsed_ns × rate / 1e9 (in scaled units).
                //
                // Watermark advance is MAX-guarded (fetch_max pattern; the
                // #1090 hazard, RV-CONNECT-06AB39CF): callers capture
                // `now_ns` BEFORE acquiring the map entry, so a preempted
                // caller can reach this line with a STALE timestamp after a
                // newer call already refilled. A plain assignment
                // (`b.last_refill_at_ns = now_ns`) would REGRESS the
                // watermark; the next call with the newer timestamp then
                // re-credits an already-credited interval — an over-refill
                // with no aggregate cap. `watermark = prior.max(now_ns)`
                // turns a stale call into a zero-refill no-op and never
                // lets the stored watermark go backwards, so total refill
                // across any out-of-order call sequence is bounded by the
                // true wall-clock span. The shard write-lock held by
                // `entry` makes this read-modify-write atomic; the
                // max-guard supplies the cross-call ordering the lock
                // alone does not.
                let prior = b.last_refill_at_ns;
                let watermark = prior.max(now_ns);
                let elapsed = watermark.saturating_sub(prior);
                let refill = elapsed.saturating_mul(rate as u64);
                b.micro_tokens = b.micro_tokens.saturating_add(refill).min(capacity);
                b.last_refill_at_ns = watermark;

                let cost = 1_000_000_000u64;
                if b.micro_tokens >= cost {
                    b.micro_tokens -= cost;
                    RateDecision::Allowed
                } else {
                    let deficit = cost - b.micro_tokens;
                    let secs_to_wait = (deficit / (rate as u64)) / 1_000_000_000;
                    let secs_u32 = (secs_to_wait as u32).max(1);
                    RateDecision::RateLimited {
                        retry_after_secs: secs_u32,
                    }
                }
            }
            Entry::Vacant(entry) => {
                if !self.reserve_bucket(subnet) {
                    return RateDecision::RateLimited {
                        retry_after_secs: 1,
                    };
                }
                // First request from this subnet: bucket starts FULL.
                let cost = 1_000_000_000u64;
                entry.insert(BucketState {
                    micro_tokens: capacity - cost,
                    last_refill_at_ns: now_ns,
                });
                RateDecision::Allowed
            }
        }
    }

    fn gc(&self, now_ns: u64) {
        // Drop buckets idle for >5 minutes.
        let cutoff = now_ns.saturating_sub(5 * ns::MINUTE);
        self.retain_buckets(|b| b.last_refill_at_ns >= cutoff);
    }
}

// Tests live in crate::server::tests::security::rate_limit_tests.
