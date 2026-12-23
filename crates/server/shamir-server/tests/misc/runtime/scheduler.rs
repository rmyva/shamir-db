//! Integration tests for the background-task scheduler.
//!
//! Coverage:
//! - Smoke: spawn all tasks then `shutdown` joins them cleanly.
//! - Lockout GC: same pattern with a stub `LockoutStore`.
//! - Audit checkpoint: a `MockAuditAppender` counts `checkpoint(...)` calls.

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::audit_chain::{AuditAppender, AuditChain, AuditEntry};
use shamir_connect::server::family::snapshot::NewFamily;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::lockout::{
    FailureOutcome, InMemoryLockoutStore, LockoutStore, PairKey, PairStatus,
};
use shamir_connect::server::rate_limit::{InMemoryRateLimiter, RateDecision, RateLimiter};
use shamir_connect::server::rotation::ServerIdentityState;
use shamir_connect::server::session::SessionStore;
use shamir_server::scheduler::{Scheduler, SchedulerConfig, SchedulerInputs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use zeroize::Zeroizing;

// ---------------------------------------------------------------------------
// Mocks
// ---------------------------------------------------------------------------

/// Lockout store stub that counts `gc()` calls.
#[derive(Default)]
struct CountingLockoutStore {
    gc_calls: AtomicUsize,
    /// D3-card: when set to 1, the next `gc()` panics once (and clears the
    /// flag) — used to prove a panicking tick does not kill the scheduler
    /// task (`safe_run` catch_unwind), so later ticks still run.
    panic_once: AtomicUsize,
}

impl LockoutStore for CountingLockoutStore {
    fn register_failure(&self, _key: PairKey, _now_ns: u64) -> FailureOutcome {
        FailureOutcome::Backoff { delay_ms: 0 }
    }
    fn reset_on_success(&self, _key: PairKey) {}
    fn pair_status(&self, _key: PairKey, _now_ns: u64) -> PairStatus {
        PairStatus {
            locked_until_ns: None,
            backoff_until_ns: None,
            last_fail_at_ns: None,
        }
    }
    fn is_locked_out(&self, _key: PairKey, _now_ns: u64) -> bool {
        false
    }
    fn current_backoff_ms(&self, _key: PairKey, _now_ns: u64) -> u64 {
        0
    }
    fn admin_unlock_user(&self, _username_hash: [u8; 16]) {}
    fn gc(&self, _now_ns: u64) {
        if self.panic_once.swap(0, Ordering::SeqCst) == 1 {
            panic!("intentional first scheduler tick panic");
        }
        self.gc_calls.fetch_add(1, Ordering::SeqCst);
    }
}

/// Rate limiter stub that counts `gc()` calls.
#[derive(Default)]
struct CountingRateLimiter {
    gc_calls: AtomicUsize,
}

impl RateLimiter for CountingRateLimiter {
    fn check(
        &self,
        _subnet: shamir_connect::server::lockout::Subnet,
        _now_ns: u64,
    ) -> RateDecision {
        RateDecision::Allowed
    }
    fn gc(&self, _now_ns: u64) {
        self.gc_calls.fetch_add(1, Ordering::SeqCst);
    }
}

/// Audit appender mock that counts `append_entry` and `checkpoint` calls.
#[derive(Default)]
struct MockAuditAppender {
    appends: AtomicUsize,
    checkpoints: AtomicUsize,
}

impl AuditAppender for MockAuditAppender {
    fn append_entry(&self, _entry: &AuditEntry) -> Result<(), std::io::Error> {
        self.appends.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn checkpoint(&self, _next_seq: u64, _prev_hmac: &[u8; 32]) -> Result<(), std::io::Error> {
        self.checkpoints.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn fast_config() -> SchedulerConfig {
    SchedulerConfig {
        lockout_gc_period: Duration::from_millis(50),
        rate_limit_gc_period: Duration::from_millis(50),
        session_gc_period: Duration::from_millis(50),
        audit_checkpoint_period: Duration::from_millis(50),
        identity_finalize_period: Duration::from_millis(50),
    }
}

fn build_inputs(
    lockout: Arc<dyn LockoutStore>,
    rate_limit: Arc<dyn RateLimiter>,
    audit_appender: Arc<dyn AuditAppender>,
) -> SchedulerInputs {
    SchedulerInputs {
        lockout,
        rate_limit,
        session_store: Arc::new(SessionStore::new()),
        family_store: Arc::new(SessionFamilyStore::new()),
        session_max_age_ns: 24 * 60 * 60 * 1_000_000_000,
        session_idle_ttl_ns: 30 * 60 * 1_000_000_000,
        audit_chain: Arc::new(AuditChain::new([0u8; 32])),
        audit_appender,
        identity: Arc::new(ServerIdentityState::fresh()),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn spawn_creates_tasks_then_shutdown_joins_them() {
    let lockout: Arc<dyn LockoutStore> = Arc::new(InMemoryLockoutStore::new());
    let rate_limit: Arc<dyn RateLimiter> = Arc::new(InMemoryRateLimiter::new(0));
    let appender: Arc<dyn AuditAppender> = Arc::new(MockAuditAppender::default());

    let inputs = build_inputs(lockout, rate_limit, appender);
    let scheduler = Scheduler::spawn(inputs, SchedulerConfig::default_for_production());

    // Immediate shutdown — should not panic, all 5 handles must complete.
    scheduler.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn lockout_gc_runs_at_interval() {
    let lockout_concrete: Arc<CountingLockoutStore> = Arc::new(CountingLockoutStore::default());
    let lockout: Arc<dyn LockoutStore> = lockout_concrete.clone();
    let rate_limit: Arc<dyn RateLimiter> = Arc::new(InMemoryRateLimiter::new(0));
    let appender: Arc<dyn AuditAppender> = Arc::new(MockAuditAppender::default());

    let inputs = build_inputs(lockout, rate_limit, appender);
    let scheduler = Scheduler::spawn(inputs, fast_config());

    tokio::time::sleep(Duration::from_millis(250)).await;
    scheduler.shutdown().await;

    let calls = lockout_concrete.gc_calls.load(Ordering::SeqCst);
    assert!(
        calls >= 1,
        "lockout_gc should have been called at least once; got {}",
        calls
    );
}

#[tokio::test(start_paused = true)]
async fn audit_checkpoint_runs_at_interval() {
    let lockout: Arc<dyn LockoutStore> = Arc::new(InMemoryLockoutStore::new());
    let rate_limit: Arc<dyn RateLimiter> = Arc::new(InMemoryRateLimiter::new(0));
    let appender_concrete: Arc<MockAuditAppender> = Arc::new(MockAuditAppender::default());
    let appender: Arc<dyn AuditAppender> = appender_concrete.clone();

    let inputs = build_inputs(lockout, rate_limit, appender);
    let scheduler = Scheduler::spawn(inputs, fast_config());

    tokio::time::sleep(Duration::from_millis(250)).await;
    scheduler.shutdown().await;

    let checkpoints = appender_concrete.checkpoints.load(Ordering::SeqCst);
    assert!(
        checkpoints >= 1,
        "audit_checkpoint should have been called at least once; got {}",
        checkpoints
    );
}

#[tokio::test(start_paused = true)]
async fn session_gc_drops_expired_families() {
    let families = Arc::new(SessionFamilyStore::new());
    families
        .open_family(
            NewFamily {
                user_id: [7; 16],
                credential_id: String::new(),
                credential_epoch: 0,
                audience: "shamir-db".to_owned(),
                origin: None,
                binding: SessionBindingProfile::new(
                    "tcp".to_owned(),
                    TransportKind::Tcp,
                    BindingMode::None,
                    [0; 32],
                ),
                holder: HolderSigner::Mac(Zeroizing::new([9; 32])).verifying(),
            },
            1,
        )
        .expect("open family");
    let mut inputs = build_inputs(
        Arc::new(InMemoryLockoutStore::new()),
        Arc::new(InMemoryRateLimiter::new(0)),
        Arc::new(MockAuditAppender::default()),
    );
    inputs.family_store = families.clone();
    let scheduler = Scheduler::spawn(inputs, fast_config());

    tokio::time::sleep(Duration::from_millis(250)).await;
    scheduler.shutdown().await;

    assert_eq!(families.family_count(), 0, "expired family is collected");
}

#[tokio::test(start_paused = true)]
async fn rate_limit_gc_runs_at_interval() {
    let lockout: Arc<dyn LockoutStore> = Arc::new(InMemoryLockoutStore::new());
    let rate_concrete: Arc<CountingRateLimiter> = Arc::new(CountingRateLimiter::default());
    let rate_limit: Arc<dyn RateLimiter> = rate_concrete.clone();
    let appender: Arc<dyn AuditAppender> = Arc::new(MockAuditAppender::default());

    let inputs = build_inputs(lockout, rate_limit, appender);
    let scheduler = Scheduler::spawn(inputs, fast_config());

    tokio::time::sleep(Duration::from_millis(250)).await;
    scheduler.shutdown().await;

    let calls = rate_concrete.gc_calls.load(Ordering::SeqCst);
    assert!(
        calls >= 1,
        "rate_limit_gc should have been called at least once; got {}",
        calls
    );
}

/// Regression (RV-SERVER-D card 1): a panic inside one scheduler tick must
/// not kill the background task — `Scheduler::spawn` wraps each tick in
/// `safe_run` (`catch_unwind`), so the task survives and later ticks still
/// fire. Revert-fails: removing the `safe_run` wrapper makes the first
/// (panicking) tick abort the spawned task; the second advance never runs
/// and `gc_calls` stays 0.
#[tokio::test(start_paused = true)]
async fn rv_server_024b9bc4_panicking_tick_does_not_kill_scheduler() {
    let lockout_concrete: Arc<CountingLockoutStore> = Arc::new(CountingLockoutStore::default());
    lockout_concrete.panic_once.store(1, Ordering::SeqCst);
    let lockout: Arc<dyn LockoutStore> = lockout_concrete.clone();
    let rate_limit: Arc<dyn RateLimiter> = Arc::new(InMemoryRateLimiter::new(0));
    let appender: Arc<dyn AuditAppender> = Arc::new(MockAuditAppender::default());

    let inputs = build_inputs(lockout, rate_limit, appender);
    let scheduler = Scheduler::spawn(inputs, fast_config());

    // First 50ms tick: gc() panics; `safe_run` swallows it. `sleep` under the
    // paused clock lets the spawned task run every interval tick in order
    // (as in the sibling tests), so later ticks fire once the flag is cleared.
    tokio::time::sleep(Duration::from_millis(250)).await;
    scheduler.shutdown().await;

    let calls = lockout_concrete.gc_calls.load(Ordering::SeqCst);
    assert!(
        calls >= 1,
        "scheduler must survive a panicking tick; got {calls} later gc() calls"
    );
}
