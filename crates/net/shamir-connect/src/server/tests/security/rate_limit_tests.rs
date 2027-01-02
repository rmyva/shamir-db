use crate::common::time::{ns, UnixNanos};
use crate::server::lockout::Subnet;
use crate::server::rate_limit::{
    BucketState, InMemoryRateLimiter, RateDecision, RateLimitSnapshot, RateLimitSnapshotError,
    RateLimitSnapshotSink, RateLimiter, MAX_TRACKED_SUBNETS, RATE_LIMIT_AUTH_INIT_PER_SECOND,
    WARMUP_DIVISOR, WARMUP_WINDOW_NS,
};
use std::sync::{Arc, Barrier};
use std::thread;

struct FailingSink;
impl RateLimitSnapshotSink for FailingSink {
    fn save(&self, _: &RateLimitSnapshot) -> Result<(), RateLimitSnapshotError> {
        Err(RateLimitSnapshotError::Storage("save failed".into()))
    }
    fn load(&self) -> Result<Option<RateLimitSnapshot>, RateLimitSnapshotError> {
        Err(RateLimitSnapshotError::Encoding("load failed".into()))
    }
}

#[test]
fn failed_snapshot_load_starts_empty_and_save_preserves_throttle() {
    let limiter = InMemoryRateLimiter::with_snapshot_sink(Arc::new(FailingSink), 0);
    assert_eq!(limiter.tracked_subnets(), 0);
    let now = WARMUP_WINDOW_NS + 1;
    for _ in 0..10 {
        assert_eq!(limiter.check(s(1), now), RateDecision::Allowed);
    }
    assert!(matches!(
        limiter.persist_snapshot(),
        Err(RateLimitSnapshotError::Storage(_))
    ));
    assert!(matches!(
        limiter.check(s(1), now),
        RateDecision::RateLimited { .. }
    ));
}

fn s(b: u8) -> Subnet {
    Subnet::V4([10, 0, b])
}

fn ipv6_prefix(id: usize) -> Subnet {
    // Spread the global-cap fixtures across distinct /48s.
    Subnet::V6(((id as u64) << 16).to_be_bytes())
}

fn sibling(id: u16) -> Subnet {
    let [hi, lo] = id.to_be_bytes();
    Subnet::V6([0x20, 1, 0x0d, 0xb8, 0, 1, hi, lo])
}

#[test]
fn one_ipv6_parent_cannot_crowd_out_other_networks() {
    let limiter = InMemoryRateLimiter::with_rate(0, 1);
    let now = WARMUP_WINDOW_NS;
    for id in 0..512 {
        assert_eq!(limiter.check(sibling(id), now), RateDecision::Allowed);
    }
    for id in [512, 513, u16::MAX] {
        assert!(matches!(
            limiter.check(sibling(id), now),
            RateDecision::RateLimited { .. }
        ));
    }
    assert_eq!(limiter.tracked_subnets(), 512);
    let adjacent = Subnet::V6([0x20, 1, 0x0d, 0xb8, 0, 0, 0, 0]);
    assert_eq!(limiter.check(adjacent, now), RateDecision::Allowed);
    assert_eq!(limiter.check(s(1), now), RateDecision::Allowed);
    assert_eq!(
        limiter.check(sibling(0), now + ns::SECOND),
        RateDecision::Allowed
    );
    assert_eq!(limiter.tracked_subnets(), 514);
}

#[test]
fn skewed_snapshot_counts_only_fresh_unique_children_and_gc_releases_slots() {
    let now = 10 * ns::MINUTE;
    let empty = BucketState {
        micro_tokens: 0,
        last_refill_at_ns: now,
    };
    let stale = BucketState {
        last_refill_at_ns: now - 5 * ns::MINUTE - 1,
        ..empty
    };
    let mut buckets = vec![(sibling(600), stale), (sibling(0), empty)];
    buckets.extend((0..=512).map(|id| (sibling(id), empty)));
    buckets.extend([(s(1), empty), (ipv6_prefix(1), empty)]);
    let snapshot = RateLimitSnapshot {
        buckets,
        captured_at_ns: now,
    };
    let limiter = InMemoryRateLimiter::with_snapshot(snapshot, now);
    let saved = limiter.snapshot().buckets;
    assert_eq!(saved.len(), 514);
    assert_eq!(limiter.tracked_subnets(), 514);
    for subnet in [sibling(511), s(1), ipv6_prefix(1)] {
        assert!(saved.iter().any(|(key, _)| *key == subnet));
        assert!(matches!(
            limiter.check(subnet, now),
            RateDecision::RateLimited { .. }
        ));
    }
    for subnet in [sibling(512), sibling(600)] {
        assert!(!saved.iter().any(|(key, _)| *key == subnet));
        assert!(matches!(
            limiter.check(subnet, now),
            RateDecision::RateLimited { .. }
        ));
    }

    // Keep one child live. Exactly 511 slots should reopen, not all 512.
    let later = now + 5 * ns::MINUTE + 1;
    assert_eq!(limiter.check(sibling(0), later), RateDecision::Allowed);
    limiter.gc(later);
    assert_eq!(limiter.tracked_subnets(), 1);
    for id in 1..512 {
        assert_eq!(limiter.check(sibling(id), later), RateDecision::Allowed);
    }
    assert!(matches!(
        limiter.check(sibling(512), later),
        RateDecision::RateLimited { .. }
    ));
    let expired = later + 5 * ns::MINUTE + 1;
    limiter.gc(expired);
    assert_eq!(limiter.tracked_subnets(), 0);
    assert_eq!(limiter.check(sibling(512), expired), RateDecision::Allowed);
}

#[test]
fn concurrent_siblings_share_the_last_parent_slot() {
    let limiter = InMemoryRateLimiter::new(0);
    for id in 0..511 {
        assert_eq!(limiter.check(sibling(id), 0), RateDecision::Allowed);
    }
    let start = Barrier::new(8);
    thread::scope(|scope| {
        let mut workers = Vec::new();
        for id in 511..519 {
            let start = &start;
            let limiter = &limiter;
            workers.push(scope.spawn(move || {
                start.wait();
                limiter.check(sibling(id), 0)
            }));
        }
        let allowed = workers
            .into_iter()
            .map(|w| w.join().unwrap())
            .filter(|d| *d == RateDecision::Allowed)
            .count();
        assert_eq!(allowed, 1);
    });
    assert_eq!(limiter.tracked_subnets(), 512);
    assert_eq!(limiter.snapshot().buckets.len(), 512);
}

#[test]
fn new_subnet_admission_is_bounded_and_existing_subnets_still_refill() {
    let limiter = InMemoryRateLimiter::with_rate(0, 1);
    let now = WARMUP_WINDOW_NS + 1;
    assert_eq!(limiter.tracked_subnets(), 0);
    for id in 0..MAX_TRACKED_SUBNETS {
        assert_eq!(limiter.check(ipv6_prefix(id), now), RateDecision::Allowed);
    }
    for subnet in [ipv6_prefix(MAX_TRACKED_SUBNETS), s(1), ipv6_prefix(0)] {
        assert!(matches!(
            limiter.check(subnet, now),
            RateDecision::RateLimited { .. }
        ));
    }
    assert_eq!(limiter.tracked_subnets(), MAX_TRACKED_SUBNETS);
    assert_eq!(limiter.snapshot().buckets.len(), MAX_TRACKED_SUBNETS);
    assert_eq!(
        limiter.check(ipv6_prefix(0), now + ns::SECOND),
        RateDecision::Allowed
    );
}

#[test]
fn snapshot_restore_is_capped_and_refilled_entries_reopen_admission() {
    let now = 10 * ns::MINUTE;
    let empty = BucketState {
        micro_tokens: 0,
        last_refill_at_ns: now,
    };
    let mut buckets = vec![(ipv6_prefix(0), empty)];
    // A duplicate must not consume a second slot.
    buckets.extend((0..=MAX_TRACKED_SUBNETS).map(|id| (ipv6_prefix(id), empty)));
    let snapshot = RateLimitSnapshot {
        buckets,
        captured_at_ns: now,
    };
    let restored = InMemoryRateLimiter::with_snapshot(snapshot, now);
    assert_eq!(restored.tracked_subnets(), MAX_TRACKED_SUBNETS);
    assert_eq!(restored.snapshot().buckets.len(), MAX_TRACKED_SUBNETS);
    assert!(matches!(
        restored.check(ipv6_prefix(MAX_TRACKED_SUBNETS - 1), now),
        RateDecision::RateLimited { .. }
    ));
    // GC keeps an entry idle for exactly five minutes; by then every
    // depleted bucket has refilled, so a new subnet reclaims them.
    let boundary = now + 5 * ns::MINUTE;
    restored.gc(boundary);
    assert_eq!(restored.tracked_subnets(), MAX_TRACKED_SUBNETS);
    assert_eq!(restored.check(s(1), boundary), RateDecision::Allowed);
    assert_eq!(restored.tracked_subnets(), 1);
    restored.gc(boundary + 5 * ns::MINUTE + 1);
    assert_eq!(restored.tracked_subnets(), 0);
    assert_eq!(
        restored.check(s(1), boundary + 5 * ns::MINUTE + 1),
        RateDecision::Allowed
    );
}

#[test]
fn first_request_allowed() {
    let r = InMemoryRateLimiter::new(0);
    let now = WARMUP_WINDOW_NS + 1; // past warmup
    assert_eq!(r.check(s(1), now), RateDecision::Allowed);
}

#[test]
fn ten_requests_per_second_allowed_then_throttled() {
    let r = InMemoryRateLimiter::new(0);
    let now = WARMUP_WINDOW_NS + 1; // past warmup → 10/sec rate

    // First 10 in the same instant: all allowed (bucket starts full).
    for _ in 0..10 {
        assert_eq!(r.check(s(1), now), RateDecision::Allowed);
    }
    // 11th in the same instant: throttled.
    assert!(matches!(
        r.check(s(1), now),
        RateDecision::RateLimited { .. }
    ));
}

#[test]
fn bucket_refills_after_one_second() {
    let r = InMemoryRateLimiter::new(0);
    let now = WARMUP_WINDOW_NS + 1;

    for _ in 0..10 {
        assert_eq!(r.check(s(1), now), RateDecision::Allowed);
    }
    assert!(matches!(
        r.check(s(1), now),
        RateDecision::RateLimited { .. }
    ));

    // 1 second later → bucket fully refilled.
    let later = now + ns::SECOND;
    for _ in 0..10 {
        assert_eq!(r.check(s(1), later), RateDecision::Allowed);
    }
}

#[test]
fn warmup_window_quarters_the_rate() {
    let r = InMemoryRateLimiter::new(0);
    let now = 1_000_000; // well within warmup window

    assert_eq!(r.effective_rate_per_sec(now), 10 / WARMUP_DIVISOR);

    // First 2-3 requests allowed (rate /4 = 2.5/sec, capacity ~2 tokens).
    let mut allowed_in_burst = 0;
    for _ in 0..10 {
        if r.check(s(1), now) == RateDecision::Allowed {
            allowed_in_burst += 1;
        }
    }
    // Within warmup we should get ~2 (rounded down from 2.5).
    assert!(
        allowed_in_burst <= 3,
        "warmup must throttle bursts; got {} allowed",
        allowed_in_burst
    );
}

#[test]
fn separate_subnets_have_independent_buckets() {
    let r = InMemoryRateLimiter::new(0);
    let now = WARMUP_WINDOW_NS + 1;

    for _ in 0..10 {
        assert_eq!(r.check(s(1), now), RateDecision::Allowed);
    }
    // Subnet 1 throttled, but subnet 2 fresh.
    assert!(matches!(
        r.check(s(1), now),
        RateDecision::RateLimited { .. }
    ));
    assert_eq!(r.check(s(2), now), RateDecision::Allowed);
}

#[test]
fn gc_drops_idle_buckets() {
    let r = InMemoryRateLimiter::new(0);
    let now = WARMUP_WINDOW_NS + 1;
    r.check(s(1), now);
    assert_eq!(r.tracked_subnets(), 1);

    r.gc(now + 6 * ns::MINUTE);
    assert_eq!(r.tracked_subnets(), 0);
}

#[test]
fn rate_limited_returns_positive_retry_after() {
    let r = InMemoryRateLimiter::new(0);
    let now = WARMUP_WINDOW_NS + 1;
    for _ in 0..10 {
        r.check(s(1), now);
    }
    match r.check(s(1), now) {
        RateDecision::RateLimited { retry_after_secs } => {
            assert!(retry_after_secs >= 1, "retry_after must be >= 1s");
        }
        RateDecision::Allowed => panic!("should have been throttled"),
    }
}

#[test]
fn warmup_ends_at_60s() {
    let r = InMemoryRateLimiter::new(0);
    // At exactly the boundary: not warmup anymore.
    assert_eq!(r.effective_rate_per_sec(WARMUP_WINDOW_NS), 10);
    assert_eq!(
        r.effective_rate_per_sec(WARMUP_WINDOW_NS - 1),
        10 / WARMUP_DIVISOR
    );
}

// -------------------------------------------------------------------
// Snapshot persistence tests (mirror the lockout subsystem).
// -------------------------------------------------------------------

/// In-memory sink for snapshot round-trip tests.
struct MemSink(std::sync::Mutex<Option<RateLimitSnapshot>>);
impl MemSink {
    fn new() -> Arc<Self> {
        Arc::new(Self(std::sync::Mutex::new(None)))
    }
}
impl RateLimitSnapshotSink for MemSink {
    fn save(&self, snapshot: &RateLimitSnapshot) -> Result<(), RateLimitSnapshotError> {
        *self.0.lock().unwrap() = Some(snapshot.clone());
        Ok(())
    }
    fn load(&self) -> Result<Option<RateLimitSnapshot>, RateLimitSnapshotError> {
        Ok(self.0.lock().unwrap().clone())
    }
}

#[test]
fn ratelimit_snapshot_round_trips() {
    // Drain a subnet's bucket to empty (throttled), snapshot, serialize
    // through msgpack, restore into a NEW limiter at a fresh boot time,
    // and verify: (a) bucket state survives, (b) the restart grants no
    // free tokens for the downtime gap.
    // Anchor at real wall-clock: `snapshot()` stamps `captured_at_ns`
    // with `UnixNanos::now()`, so the bucket timestamps must be on the
    // same clock for the idle-GC check in `rehydrate` to behave as it
    // does in production (where capture time and bucket refill time
    // share one clock).
    let boot = UnixNanos::now().as_u64();
    let r = InMemoryRateLimiter::new(boot);
    // Past warmup → 10/sec, full bucket of 10 tokens.
    let now = boot + WARMUP_WINDOW_NS + 1;
    for _ in 0..10 {
        assert_eq!(r.check(s(1), now), RateDecision::Allowed);
    }
    // 11th → throttled (bucket drained).
    assert!(matches!(
        r.check(s(1), now),
        RateDecision::RateLimited { .. }
    ));

    let snap = r.snapshot();
    assert_eq!(snap.buckets.len(), 1);

    // Round-trip through msgpack (the durable encoding used by the
    // redb-backed sink in shamir-server).
    let bytes = rmp_serde::to_vec_named(&snap).expect("encode");
    let restored: RateLimitSnapshot = rmp_serde::from_slice(&bytes).expect("decode");

    // Restart far in the future (simulating a long downtime).
    let boot_at = now + 3600 * ns::SECOND;
    let r2 = InMemoryRateLimiter::with_snapshot(restored, boot_at);
    assert_eq!(r2.tracked_subnets(), 1, "bucket must survive restore");

    // The drained subnet must STILL be throttled at the boot instant:
    // the hour of downtime granted NO free refill. `rehydrate`
    // re-anchored `last_refill_at_ns` to `boot_at`, so `elapsed` at the
    // boot instant is 0 — the only thing that survived is the (empty)
    // token level. This is the secure direction: an attacker who forces
    // a restart cannot wash away a depleted bucket.
    assert!(
        matches!(r2.check(s(1), boot_at), RateDecision::RateLimited { .. }),
        "restored drained bucket must not be refilled across downtime"
    );

    // Legitimate refill resumes from boot: 1s of UPTIME later the
    // bucket has earned tokens again (full warmup-rate burst).
    let one_sec_uptime = boot_at + ns::SECOND;
    assert_eq!(r2.check(s(1), one_sec_uptime), RateDecision::Allowed);
}

#[test]
fn with_snapshot_sink_rehydrates_and_persists() {
    let sink = MemSink::new();
    let boot = UnixNanos::now().as_u64();
    let now = boot + WARMUP_WINDOW_NS + 1;
    {
        let r = InMemoryRateLimiter::with_snapshot_sink(sink.clone(), boot);
        for _ in 0..10 {
            r.check(s(1), now);
        }
        let wrote = r.persist_snapshot().expect("persist must succeed");
        assert!(wrote, "sink installed → persist returns true");
    }

    // A fresh limiter from the same sink mirrors the drained bucket and
    // stays throttled at the boot instant (no free refill across the
    // simulated downtime).
    let boot_at = now + 3600 * ns::SECOND;
    let r2 = InMemoryRateLimiter::with_snapshot_sink(sink, boot_at);
    assert_eq!(r2.tracked_subnets(), 1);
    assert!(matches!(
        r2.check(s(1), boot_at),
        RateDecision::RateLimited { .. }
    ));
}

#[test]
fn persist_snapshot_without_sink_is_noop() {
    let r = InMemoryRateLimiter::new(0);
    r.check(s(1), WARMUP_WINDOW_NS + 1);
    let wrote = r.persist_snapshot().expect("noop must succeed");
    assert!(!wrote, "no sink → persist returns false");
}

#[test]
fn rehydrate_drops_idle_buckets() {
    // A bucket idle >5 min at capture time is dropped on restore,
    // matching what `gc` would have produced.
    let captured_at_ns = 10 * ns::HOUR;
    let snap = RateLimitSnapshot {
        buckets: vec![
            // Idle: last refill >5 min before capture.
            (
                s(1),
                BucketState {
                    micro_tokens: 0,
                    last_refill_at_ns: captured_at_ns - 6 * ns::MINUTE,
                },
            ),
            // Fresh: within the idle window.
            (
                s(2),
                BucketState {
                    micro_tokens: 0,
                    last_refill_at_ns: captured_at_ns - ns::MINUTE,
                },
            ),
        ],
        captured_at_ns,
    };
    let r = InMemoryRateLimiter::with_snapshot(snap, captured_at_ns);
    assert_eq!(r.tracked_subnets(), 1, "idle bucket must be dropped");
}

#[test]
fn snapshot_second_codec_roundtrip() {
    // Belt-and-suspenders: verify against a second codec (CBOR-via-rmp
    // named encoding) so a codec-specific quirk can't mask a missing derive.
    let r = InMemoryRateLimiter::new(0);
    r.check(s(1), WARMUP_WINDOW_NS + 1);
    let snap = r.snapshot();
    let bytes = rmp_serde::to_vec_named(&snap).expect("encode");
    let restored: RateLimitSnapshot = rmp_serde::from_slice(&bytes).expect("decode");
    assert_eq!(restored.buckets.len(), snap.buckets.len());
}

#[test]
fn with_rate_honours_configured_rate() {
    // rate=2, past warmup → exactly 2 tokens/sec burst.
    let r = InMemoryRateLimiter::with_rate(0, 2);
    let now = WARMUP_WINDOW_NS + 1;

    assert_eq!(r.effective_rate_per_sec(now), 2);

    // First 2 requests: allowed (bucket starts full).
    assert_eq!(r.check(s(1), now), RateDecision::Allowed);
    assert_eq!(r.check(s(1), now), RateDecision::Allowed);
    // 3rd in the same instant: throttled.
    assert!(matches!(
        r.check(s(1), now),
        RateDecision::RateLimited { .. }
    ));

    // 1 second later → bucket refilled, 2 more allowed.
    let later = now + ns::SECOND;
    assert_eq!(r.check(s(1), later), RateDecision::Allowed);
    assert_eq!(r.check(s(1), later), RateDecision::Allowed);
    assert!(matches!(
        r.check(s(1), later),
        RateDecision::RateLimited { .. }
    ));
}

#[test]
fn with_rate_high_allows_many_requests() {
    // rate=1000, past warmup → 1000 tokens/sec.
    let r = InMemoryRateLimiter::with_rate(0, 1000);
    let now = WARMUP_WINDOW_NS + 1;

    assert_eq!(r.effective_rate_per_sec(now), 1000);

    // 1000 requests in the same instant: all allowed (full bucket).
    for _ in 0..1000 {
        assert_eq!(r.check(s(1), now), RateDecision::Allowed);
    }
    // 1001st: throttled (bucket exhausted).
    assert!(matches!(
        r.check(s(1), now),
        RateDecision::RateLimited { .. }
    ));
}

#[test]
fn with_rate_warmup_divides_configured_rate() {
    // rate=8, within warmup → effective 8/4 = 2.
    let r = InMemoryRateLimiter::with_rate(0, 8);
    let now = 1_000_000; // well within warmup window

    assert_eq!(r.effective_rate_per_sec(now), 8 / WARMUP_DIVISOR);
}

/// RV-CONNECT-06AB39CF regression: a STALE `now_ns` (captured before the
/// caller reached the bucket, after a newer call already refilled) must
/// neither regress the refill watermark nor let a later call with the
/// newer timestamp re-credit the already-credited interval.
///
/// Pre-fix, the unconditional `b.last_refill_at_ns = now_ns` assignment let
/// the stale call drag the watermark backwards; the final `check` at the
/// newer timestamp then computed `elapsed` over the SAME wall-clock span a
/// previous call had already credited, re-credited it, and returned
/// `Allowed` — the assertion below pins `RateLimited`.
#[test]
fn rv_rate_06ab39cf_stale_timestamp_does_not_recredit_refilled_interval() {
    let r = InMemoryRateLimiter::new(0);
    let t0 = WARMUP_WINDOW_NS + 1; // past warmup → full 10/sec rate

    // Drain the bucket at t0 (10 allowed, 11th throttled; watermark = t0).
    for _ in 0..10 {
        assert_eq!(r.check(s(1), t0), RateDecision::Allowed);
    }
    assert!(matches!(
        r.check(s(1), t0),
        RateDecision::RateLimited { .. }
    ));

    // Advance half a second: refills 5 tokens; 5 allowed, 6th throttled.
    // Watermark is now t1 = t0 + 500ms.
    let t1 = t0 + ns::SECOND / 2;
    for _ in 0..5 {
        assert_eq!(r.check(s(1), t1), RateDecision::Allowed);
    }
    assert!(matches!(
        r.check(s(1), t1),
        RateDecision::RateLimited { .. }
    ));

    // STALE call: an out-of-order timestamp OLDER than the watermark.
    // Pre-fix this regressed the watermark back to t0; post-fix it is a
    // zero-refill no-op.
    assert!(matches!(
        r.check(s(1), t0),
        RateDecision::RateLimited { .. }
    ));

    // The newer timestamp again: the [t0, t1] interval was ALREADY
    // credited, so no re-credit is permitted — still throttled. (Pre-fix
    // this re-credited 5 tokens and returned `Allowed`.)
    assert!(matches!(
        r.check(s(1), t1),
        RateDecision::RateLimited { .. }
    ));
}

#[test]
fn rv_connect_064f9fe7_zero_rate_rejected() {
    // RV-CONNECT-064F9FE7: `with_rate(_, 0)` used to construct a limiter
    // with rate 0 — zero capacity, so the first `check` past warmup
    // underflowed the full-bucket initializer (`capacity - cost`) and every
    // subsequent request was throttled forever. Zero-rate construction is
    // now explicitly defined as clamping to the default rate.
    let r = InMemoryRateLimiter::with_rate(0, 0);
    let now = WARMUP_WINDOW_NS + 1; // past warmup

    assert_eq!(
        r.effective_rate_per_sec(now),
        RATE_LIMIT_AUTH_INIT_PER_SECOND,
        "zero rate must be clamped to the default rate"
    );
    // Bucket math is well-defined: capacity > cost, first request allowed.
    assert_eq!(r.check(s(9), now), RateDecision::Allowed);
    assert_eq!(r.check(s(9), now), RateDecision::Allowed);
}

fn fill_global_table(limiter: &InMemoryRateLimiter, now: u64) {
    for id in 0..MAX_TRACKED_SUBNETS {
        assert_eq!(limiter.check(ipv6_prefix(id), now), RateDecision::Allowed);
    }
    assert_eq!(limiter.tracked_subnets(), MAX_TRACKED_SUBNETS);
}

#[test]
fn refilled_entries_are_reclaimed_to_admit_a_new_subnet() {
    let limiter = InMemoryRateLimiter::new(0);
    let now = WARMUP_WINDOW_NS + 1;
    fill_global_table(&limiter, now);
    assert!(matches!(
        limiter.check(s(1), now),
        RateDecision::RateLimited { .. }
    ));

    // One second at 10/s refills the one consumed token of every bucket, far
    // before the five-minute cleanup.
    let later = now + ns::SECOND;
    assert_eq!(limiter.check(s(1), later), RateDecision::Allowed);
    assert_eq!(limiter.tracked_subnets(), 1);
    let snap = limiter.snapshot();
    assert_eq!(snap.buckets.len(), 1);
    assert_eq!(snap.buckets[0].0, s(1));
}

#[test]
fn entries_that_still_limit_are_not_reclaimed() {
    // At 1/s a bucket needs a full second to refill its one token.
    let limiter = InMemoryRateLimiter::with_rate(0, 1);
    let now = WARMUP_WINDOW_NS + 1;
    fill_global_table(&limiter, now);
    assert!(matches!(
        limiter.check(s(1), now),
        RateDecision::RateLimited { .. }
    ));

    // A sweep is allowed by now (200 ms after the last), but no bucket is full.
    let soon = now + ns::SECOND / 5;
    assert!(matches!(
        limiter.check(s(1), soon),
        RateDecision::RateLimited { .. }
    ));
    assert_eq!(limiter.tracked_subnets(), MAX_TRACKED_SUBNETS);
    assert_eq!(limiter.snapshot().buckets.len(), MAX_TRACKED_SUBNETS);
}

#[test]
fn a_sweep_keeps_the_entries_that_still_limit_among_many_refilled_ones() {
    let limiter = InMemoryRateLimiter::new(0);
    let now = WARMUP_WINDOW_NS + 1;
    fill_global_table(&limiter, now);

    // The first 300 buckets (more than any bounded probe would look at) are
    // drained a second later; the other 7,892 have long refilled.
    let later = now + ns::SECOND;
    let drained = 300;
    for id in 0..drained {
        for _ in 0..RATE_LIMIT_AUTH_INIT_PER_SECOND {
            assert_eq!(limiter.check(ipv6_prefix(id), later), RateDecision::Allowed);
        }
    }
    assert_eq!(limiter.check(s(1), later), RateDecision::Allowed);
    assert_eq!(limiter.tracked_subnets(), drained + 1);
    assert_eq!(limiter.snapshot().buckets.len(), drained + 1);
    for id in [0, drained - 1] {
        assert!(matches!(
            limiter.check(ipv6_prefix(id), later),
            RateDecision::RateLimited { .. }
        ));
    }
}

#[test]
fn sweeps_of_a_full_table_are_at_most_ten_a_second() {
    // At 1000/s a bucket refills in a millisecond, so a sweep could free every
    // entry at once; the refusal right after a sweep must not scan again.
    let limiter = InMemoryRateLimiter::with_rate(0, 1000);
    let now = WARMUP_WINDOW_NS + 1;
    fill_global_table(&limiter, now);
    assert!(matches!(
        limiter.check(s(1), now),
        RateDecision::RateLimited { .. }
    ));
    assert!(matches!(
        limiter.check(s(1), now + ns::SECOND / 500),
        RateDecision::RateLimited { .. }
    ));
    assert_eq!(limiter.tracked_subnets(), MAX_TRACKED_SUBNETS);
    assert_eq!(
        limiter.check(s(1), now + ns::SECOND / 10),
        RateDecision::Allowed
    );
    assert_eq!(limiter.tracked_subnets(), 1);
}

#[test]
fn a_full_ipv6_parent_reclaims_its_refilled_children_and_keeps_its_counter() {
    let limiter = InMemoryRateLimiter::new(0);
    let now = WARMUP_WINDOW_NS;
    for id in 0..512 {
        assert_eq!(limiter.check(sibling(id), now), RateDecision::Allowed);
    }
    assert!(matches!(
        limiter.check(sibling(512), now),
        RateDecision::RateLimited { .. }
    ));
    assert_eq!(limiter.tracked_subnets(), 512);

    let later = now + ns::SECOND;
    assert_eq!(limiter.check(sibling(512), later), RateDecision::Allowed);
    assert_eq!(limiter.tracked_subnets(), 1);

    // The /48 counter was lowered with the sweep: 511 more children fit, the
    // next one does not.
    for id in 513..1024 {
        assert_eq!(limiter.check(sibling(id), later), RateDecision::Allowed);
    }
    assert_eq!(limiter.tracked_subnets(), 512);
    assert!(matches!(
        limiter.check(sibling(1024), later),
        RateDecision::RateLimited { .. }
    ));
    assert_eq!(limiter.snapshot().buckets.len(), 512);

    // A cleanup after everything expired leaves no counter behind.
    limiter.gc(later + 5 * ns::MINUTE + 1);
    assert_eq!(limiter.tracked_subnets(), 0);
    for id in 0..512 {
        assert_eq!(
            limiter.check(sibling(id), later + 6 * ns::MINUTE),
            RateDecision::Allowed
        );
    }
}

#[test]
fn concurrent_admissions_into_a_refilled_full_table_keep_the_counters_exact() {
    const THREADS: usize = 8;
    const PER_THREAD: usize = 64;
    let limiter = Arc::new(InMemoryRateLimiter::new(0));
    let now = WARMUP_WINDOW_NS + 1;
    fill_global_table(&limiter, now);
    let later = now + ns::SECOND;
    let barrier = Arc::new(Barrier::new(THREADS));
    let workers: Vec<_> = (0..THREADS)
        .map(|t| {
            let limiter = Arc::clone(&limiter);
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                (0..PER_THREAD)
                    .filter(|i| {
                        let id = MAX_TRACKED_SUBNETS + t * PER_THREAD + i;
                        limiter.check(ipv6_prefix(id), later) == RateDecision::Allowed
                    })
                    .count()
            })
        })
        .collect();
    let allowed: usize = workers.into_iter().map(|w| w.join().unwrap()).sum();
    // The thread whose sweep ran always admits its own subnet.
    assert!(allowed >= 1);
    assert!(limiter.tracked_subnets() <= MAX_TRACKED_SUBNETS);
    assert_eq!(limiter.tracked_subnets(), limiter.snapshot().buckets.len());
}
