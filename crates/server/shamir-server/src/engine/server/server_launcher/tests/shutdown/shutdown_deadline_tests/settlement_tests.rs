//! Settlement-honesty tests for shutdown round 3: a join error, a cancelled
//! join, an outer timeout, and an HTTP drain failure are NOT proof that the
//! shutdown work ended — each must leave the typed stage in the report and
//! the data-directory lock in place.
//!
//! Each test names the broken implementation it catches in its comment.
//! The leak tests deliberately leak the lock `File`, so they run against a
//! PARENT-OWNED directory under the system temp (unique name, cleanup that
//! tolerates failure) instead of `tempfile::tempdir()`: the leaked handle
//! would keep the tempdir's own directory locked on Windows and make the
//! `TempDir` drop fail while the process is still alive.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use shamir_db::{ShutdownReport, ShutdownWaitStage};
use shamir_sync::durability::tx::tx_registry::{ReaperTask, TxRegistry};
use shamir_test_diag::{try_install_global_tracing_ring, FlakeGuard};
use tokio::runtime::Builder as RuntimeBuilder;
use tokio::sync::Semaphore;

use super::*;

use crate::server::server_handle::{
    arm_meta_snapshot_join_probe, arm_scheduled_join_expired_probe, http_listener_settlement,
    join_tx_reaper, stop_release_sources_and_drain_tails, HttpListenerOutcome, ProducerSettlement,
    ProducerStatus, ReleaseStopBounds, Settlement, REAPER_POST_ABORT_JOIN,
};

/// Parent-owned unique directory under the system temp; cleanup is delegated
/// to the test process so a deliberately leaked Windows lock is not removed
/// while this process still owns it.
fn leaked_lock_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("shamir-2034r4-{label}-{}", std::process::id()));
    if !dir.exists() {
        std::fs::create_dir_all(dir.join("data")).expect("parent-owned data dir");
    }
    dir
}

/// A FAILED join (the reaper task panicked) must NOT report the release
/// sources as drained: `join_tx_reaper` returns `Unsettled` and the report
/// carries an error. Broken implementation caught: the old helper returned
/// `true` (settled) on any joined handle, including a panic.
#[test]
fn a_failed_reaper_join_is_not_proof() {
    let _ = try_install_global_tracing_ring();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        let mut reaper = Some(ReaperTask {
            handle: tokio::spawn(async move { panic!("reaper exploded") }),
        });
        let mut report = ShutdownReport::default();
        let settled = join_tx_reaper(&mut reaper, None, &mut report).await;
        assert!(
            matches!(settled, Settlement::Unsettled(_)),
            "a panicking reaper join is NOT proof: {settled:?}"
        );
        assert!(!report.is_clean(), "the panic must reach the report");
    });
}

/// A CANCELLED join (aborted by someone else, no clean completion) is NOT
/// proof either. Broken implementation caught: cancelled joins were silently
/// treated as the expected abort end everywhere.
#[test]
fn a_cancelled_reaper_join_is_not_proof() {
    let _ = try_install_global_tracing_ring();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let handle = tokio::spawn(async move {
            let _ = started_tx.send(());
            std::future::pending::<()>().await;
        });
        let start_deadline = tokio::time::Instant::now() + BOUND;
        tokio::time::timeout_at(start_deadline, started_rx)
            .await
            .expect("canceled-reaper task start must be bounded")
            .expect("start handshake sender");
        handle.abort();
        let mut reaper = Some(ReaperTask { handle });
        let mut report = ShutdownReport::default();
        match tokio::time::timeout_at(
            tokio::time::Instant::now() + BOUND,
            join_tx_reaper(&mut reaper, None, &mut report),
        )
        .await
        {
            Ok(settled) => assert!(
                matches!(settled, Settlement::Unsettled(_)),
                "a canceled join without our abort is NOT proof: {settled:?}"
            ),
            Err(_) => panic!("canceled reaper join exceeded its absolute deadline"),
        }
        // The join COMPLETED (with a cancelled error): a completed `JoinHandle`
        // must never be polled again (tokio panics), so the handle is consumed
        // and the Unsettled verdict above is what carries the outcome.
        assert!(
            reaper.is_none(),
            "a completed (cancelled) join consumes the handle"
        );
        assert!(!report.is_clean(), "a supervisor-cancelled join is unclean");
    });
}

/// When the reaper did not settle, the ONE ordered stop must return
/// `Unsettled` BEFORE it clears the registry or closes the tails: the
/// registry keeps its parked transaction (a producer may still register
/// releases), so a repeated call stays a safe no-op. Broken implementation
/// caught: a helper that cleared the registry and reported success after a
/// failed reaper join.
#[test]
fn an_unsettled_reaper_keeps_the_registry() {
    let _ = try_install_global_tracing_ring();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        let registry = Arc::new(TxRegistry::new());
        // Park a REAL transaction (same shape as the observability-rollback
        // probe): `remove_all` would empty the registry.
        let owner = shamir_db::access::Actor::User(shamir_db::access::principal64([4; 16]));
        let db = tokio::time::timeout_at(
            tokio::time::Instant::now() + Duration::from_secs(5),
            open_app_db_for_rollback(&owner),
        )
        .await
        .expect("the real transaction fixture opens within 5 seconds");
        let (ctx, snapshot, _tx_repo) = db
            .tx_begin_as(owner.clone(), "app", "main", "pessimistic")
            .await
            .expect("begin interactive tx");
        let handle = ctx.tx_id.0;
        let repo = db
            .get_db("app")
            .expect("fixture db")
            .get_repo("main")
            .expect("fixture repo");
        let release: crate::tx_registry::TxAbortRelease =
            Arc::new(move |parked: shamir_tx::TxContext| {
                let repo = repo.clone();
                Box::pin(async move {
                    shamir_db::engine::tx::release_interactive_tx_locks(&parked, repo.core()).await;
                })
                    as std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
            });
        registry
            .register(
                handle,
                crate::tx_registry::InteractiveTx::new(
                    ctx,
                    snapshot,
                    [1; 32],
                    [1; 16],
                    "app".into(),
                    "main".into(),
                    Duration::from_secs(3600),
                    release,
                ),
            )
            .expect("park the marker tx");
        assert!(!registry.is_empty());
        let mut reaper = Some(ReaperTask {
            handle: tokio::spawn(async move { panic!("reaper exploded") }),
        });
        let tails = registry.release_tails();
        let mut report = ShutdownReport::default();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let settled = stop_release_sources_and_drain_tails(
            &mut reaper,
            Some(&registry),
            tails.as_ref(),
            ReleaseStopBounds {
                reaper: Some((deadline, Duration::from_secs(5))),
                tail_deadline: deadline,
                tail_budget: Duration::from_secs(5),
            },
            "settlement test",
            ProducerSettlement::new(
                ProducerStatus::Settled,
                ProducerStatus::Settled,
                ProducerStatus::Pending,
                ProducerStatus::NotStarted,
            ),
            &mut report,
        )
        .await;
        assert!(
            matches!(settled, Settlement::Unsettled(_)),
            "the stop must fail closed: {settled:?}"
        );
        assert!(
            !registry.is_empty(),
            "the registry must NOT be cleared while the reaper is unproven"
        );
        let late_tail = match tails
            .as_ref()
            .expect("the new registry owns release tails")
            .spawn_lossless(async {})
        {
            Ok(handle) => handle,
            Err(_) => panic!("tail admission remains open while producer settlement is unproven"),
        };
        late_tail.await.expect("late release tail completes");
    });
}

/// With a 150 ms outer deadline the scheduled join expires at the immediate
/// early cutoff. Observe that inline expiry directly, then release the worker
/// so the owner drain can finish; the typed join verdict must retain the lock.
#[test]
fn an_outer_timeout_does_not_release_the_lock() {
    on_big_stack(|| async {
        let guard = FlakeGuard::with_watchdog(
            "an_outer_timeout_does_not_release_the_lock",
            Duration::from_secs(300),
        );
        guard.mark("outer timeout kept maintenance lock held");
        try_install_global_tracing_ring();
        let root = leaked_lock_dir("outer-timeout");
        let data_dir = root.join("data");
        let backups = root.join("backups");
        create_private_dir(&backups).expect("backups dir");

        let parked = Arc::new(Semaphore::new(0));
        let gate = Arc::new((
            Mutex::new(WorkerState::default()),
            std::sync::Condvar::new(),
        ));
        let _release_guard = ReleaseWorker(Arc::clone(&gate));
        let completed = Arc::new(AtomicBool::new(false));
        let handle = ServerLauncher::new(backup_config(data_dir.clone(), backups))
            .with_bootstrap(BootstrapMode::Skip)
            .launch_with_backup_test({
                let parked = Arc::clone(&parked);
                let gate = Arc::clone(&gate);
                move |resolved, registry, owner, shutdown| {
                    registry.arm_post_run_callback_for_shutdown_test({
                        let parked = Arc::clone(&parked);
                        let gate = Arc::clone(&gate);
                        move |_published: &Path| {
                            parked.add_permits(1);
                            wait_until(&gate, "worker release", |state| state.released);
                            None
                        }
                    });
                    spawn_for_test(
                        resolved,
                        registry,
                        owner,
                        shutdown.child_token(),
                        Duration::from_secs(3600),
                        move |ok| completed.store(ok, Ordering::SeqCst),
                        || {},
                    )
                }
            })
            .await
            .expect("launch real server with the scheduled backup worker");
        drop(
            timeout(BOUND, parked.acquire())
                .await
                .expect("the scheduled run must reach its post-run callback")
                .expect("parked semaphore open"),
        );

        let (expired_tx, expired_rx) = tokio::sync::oneshot::channel::<()>();
        let _expiry_probe = arm_scheduled_join_expired_probe(move || {
            let _ = expired_tx.send(());
        });
        let drain = tokio::spawn(crate::runtime::drain_server(
            handle,
            Duration::from_millis(150),
        ));
        timeout(BOUND, expired_rx)
            .await
            .expect("inline scheduled join expiry is observed")
            .expect("expiry probe sender open");
        assert!(
            crate::maintenance_lock::acquire_server(&data_dir).is_err(),
            "the probe fires inside the inline expiry while the worker is still parked"
        );
        release(&gate);
        let report = timeout(BOUND, drain)
            .await
            .expect("owner drain completes after worker release")
            .expect("drain task joins");
        assert!(
            crate::maintenance_lock::acquire_server(&data_dir).is_err(),
            "after the bounded shutdown the lock must STILL be held while the worker runs"
        );
        // With a 150 ms outer bound every stage budget is already spent (CI:
        // the first typed entry is the zero-budget teardown quiescence, then the
        // metadata join): the expiries are typed, and the lock stays held.
        assert!(
            !report.expired_owner_waits().is_empty(),
            "a bounded shutdown with a parked worker must record typed expired waits: {report:?}"
        );
        assert!(
            crate::maintenance_lock::acquire_server(&data_dir).is_err(),
            "the lock must stay held even after the worker exited"
        );
    });
}

/// Releases the parked test worker on every exit path, including assertion
/// failures before the test's normal release point.
struct ReleaseWorker(Arc<(Mutex<WorkerState>, std::sync::Condvar)>);

impl Drop for ReleaseWorker {
    fn drop(&mut self) {
        release(&self.0);
    }
}

/// A settled producer pair with an empty registry closes tail admission and
/// drains before returning Settled. Broken implementation caught: reporting
/// Settled while leaving tail admission open or failing to drain tails.
#[test]
fn settled_producers_close_tail_admission_and_drain() {
    let _ = try_install_global_tracing_ring();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        let registry = Arc::new(TxRegistry::new());
        let tails = registry.release_tails();
        let mut report = ShutdownReport::default();
        let deadline = tokio::time::Instant::now() + BOUND;
        let settled = stop_release_sources_and_drain_tails(
            &mut None,
            Some(&registry),
            tails.as_ref(),
            ReleaseStopBounds {
                reaper: None,
                tail_deadline: deadline,
                tail_budget: BOUND,
            },
            "settled producers test",
            ProducerSettlement::new(
                ProducerStatus::Settled,
                ProducerStatus::Settled,
                ProducerStatus::NotStarted,
                ProducerStatus::NotStarted,
            ),
            &mut report,
        )
        .await;
        assert!(
            matches!(settled, Settlement::Settled),
            "settled producers: {settled:?}"
        );
        assert!(registry.is_empty(), "the empty registry remains empty");
        let tail_admission_closed = tails
            .as_ref()
            .expect("release tails")
            .spawn_lossless(async {})
            .is_err();
        assert!(
            tail_admission_closed,
            "closed tail admission must reject new work"
        );
        assert!(report.is_clean(), "clean producer drain: {report:?}");
    });
}

/// `HttpListenerOutcome::settled()` explicitly proves both drain flags and
/// maps to a clean settlement. Broken implementation caught: a false/default
/// flag or an HTTP listener settled outcome reported as unsettled.
#[test]
fn a_settled_http_listener_is_explicit_and_clean() {
    let outcome = HttpListenerOutcome::settled();
    assert!(
        outcome.login_workers_settled,
        "login workers explicitly settled"
    );
    assert!(
        outcome.audit_consumer_settled,
        "audit consumer explicitly settled"
    );
    let mut report = ShutdownReport::default();
    assert!(
        matches!(
            http_listener_settlement(&outcome, &mut report),
            Settlement::Settled
        ),
        "clean listener outcome must settle"
    );
    assert!(report.is_clean(), "clean listener report: {report:?}");
}

/// An HTTP drain failure (login workers or audit consumer unsettled) makes
/// the report UNCLEAN with a typed stage. Broken implementation caught: the
/// HTTP listener that logged the drain failures and returned success.
#[test]
fn an_http_drain_failure_makes_the_report_unclean() {
    let mut report = ShutdownReport::default();
    let outcome = HttpListenerOutcome {
        login_workers_settled: false,
        login_worker_budget: Duration::from_secs(7),
        audit_consumer_settled: true,
        audit_consumer_budget: Duration::from_secs(2),
    };
    let settled = http_listener_settlement(&outcome, &mut report);
    assert!(
        matches!(settled, Settlement::Unsettled(_)),
        "an unsettled login-worker drain is NOT proof: {settled:?}"
    );
    assert!(
        !report.is_clean(),
        "the report must be unclean (exit 70, lock kept): {report:?}"
    );
    assert_eq!(
        report.first_expired_owner_wait().map(|w| w.stage),
        Some(shamir_db::ShutdownWaitStage::HttpLoginWorkerDrain),
        "the drain failure must be recorded TYPED: {report:?}"
    );
}

/// Catch and assert the runtime's panic mapping and bounded-shutdown choice.
#[test]
fn the_panic_mapped_result_takes_the_bounded_shutdown() {
    let runtime = RuntimeBuilder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        let (panic_tx, panic_rx) = tokio::sync::oneshot::channel();
        let result = std::thread::spawn(move || {
            let _ = panic_tx.send(());
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                panic!("test panic through catch_unwind path");
            }))
            .map_err(|_| ())
        })
        .join();
        // `blocking_recv` panics inside a runtime; the sender already fired.
        assert!(panic_rx.await.is_ok(), "panic closure ran");
        assert!(
            result.is_ok(),
            "catch_unwind must map panic to a join result"
        );
        let panic_mapping: Result<Result<(), ()>, ()> =
            result.expect("panic handler thread joined");
        assert_eq!(panic_mapping, Err(()));
        assert!(
            crate::runtime::exits_through_bounded_shutdown(panic_mapping.is_err(), None),
            "the caught panic result must select bounded runtime shutdown"
        );
        assert_eq!(
            crate::runtime::PANIC_EXIT_CODE,
            70,
            "a panic is UNCLEAN: exit 70"
        );
    });
}

/// A non-yielding reaper on a separate worker remains unsettled after the
/// helper's post-abort cap; its Drop guard releases the stall on every path.
struct ReleaseReaper(Arc<Mutex<Option<Arc<AtomicBool>>>>);

impl Drop for ReleaseReaper {
    fn drop(&mut self) {
        if let Some(keep_running) = self.0.lock().expect("reaper test cleanup").take() {
            keep_running.store(false, Ordering::Release);
        }
    }
}

/// A reaper that misses its own deadline and post-abort cap is unsettled.
/// The non-yielding section runs on a separate runtime worker and is released
/// by the guard on every assertion path.
#[test]
fn the_post_abort_reaper_join_is_bounded() {
    let _ = try_install_global_tracing_ring();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        let started = tokio::sync::Notify::new();
        let task_started = Arc::new(AtomicBool::new(false));
        let task_started_clone = Arc::clone(&task_started);
        let started_signal = Arc::new(started);
        let started_signal_clone = Arc::clone(&started_signal);
        let keep_running = Arc::new(AtomicBool::new(true));
        let cleanup_on_drop = Arc::new(Mutex::new(Some(Arc::clone(&keep_running))));
        let _release_guard = ReleaseReaper(Arc::clone(&cleanup_on_drop));
        let task_running = Arc::clone(&keep_running);
        let handle = tokio::spawn(async move {
            task_started_clone.store(true, Ordering::Release);
            started_signal_clone.notify_one();
            while task_running.load(Ordering::Acquire) {
                std::hint::black_box(1);
            }
        });
        let started_notified = started_signal.notified();
        tokio::pin!(started_notified);
        started_notified.as_mut().enable();
        tokio::time::timeout_at(tokio::time::Instant::now() + BOUND, started_notified)
            .await
            .expect("the stall start handshake is bounded");
        assert!(task_started.load(Ordering::Acquire));
        let mut reaper = Some(ReaperTask { handle });
        let mut report = ShutdownReport::default();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(20);
        let settled = tokio::time::timeout_at(
            deadline + REAPER_POST_ABORT_JOIN + Duration::from_millis(50),
            join_tx_reaper(
                &mut reaper,
                Some((deadline, Duration::from_millis(20))),
                &mut report,
            ),
        )
        .await
        .expect("post-abort reaper join timeout is bounded");
        assert!(
            matches!(settled, Settlement::Unsettled(_)),
            "the stalled reaper must remain UNSETTLED after the post-abort bound: {settled:?}"
        );
        assert!(reaper.is_some(), "an unproven reaper handle stays in place");
        // Two separate report entries: the deadline expiry and the post-abort expiry.
        assert!(
            report
                .errors()
                .iter()
                .any(|error| error.contains("interactive transaction reaper join exceeded")),
            "the deadline failure must reach the report: {report:?}"
        );
        assert!(
            report
                .errors()
                .iter()
                .any(|error| error.contains("NOT proven drained")),
            "the post-abort failure must reach the report: {report:?}"
        );

        drop(_release_guard);
        let join_deadline = tokio::time::Instant::now() + BOUND;
        let task = reaper.as_mut().expect("unproven handle remains");
        assert!(
            tokio::time::timeout_at(join_deadline, &mut task.handle)
                .await
                .is_ok(),
            "the Drop guard must release and settle the stalled worker"
        );
    });
}

/// Virtual seconds the paused-clock tests may drive by hand (see
/// `public_shutdown_bounds_meta_snapshot_join_without_outer_deadline`).
const DRIVE_STEPS: usize = 120;

/// Like [`on_big_stack`], but with EXACTLY ONE blocking thread: the test can
/// then occupy the whole pool with one parked job instead of guessing how
/// many workers a default pool would hand out.
fn on_single_blocking_thread<F, Fut>(body: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = ()>,
{
    run_blocking(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .max_blocking_threads(1)
            .build()
            .expect("test runtime")
            .block_on(body())
    })
}

/// Bounded public shutdown drives the exact 5 s metadata join while its blocking
/// pool worker remains parked, then checks the typed stage and budget.
#[test]
fn public_shutdown_bounds_meta_snapshot_join_without_outer_deadline() {
    on_single_blocking_thread(|| async {
        let guard = FlakeGuard::with_watchdog(
            "public_shutdown_bounds_meta_snapshot_join_without_outer_deadline",
            Duration::from_secs(150),
        );
        try_install_global_tracing_ring();
        let temp = tempfile::tempdir().expect("test root");
        let data_dir = temp.path().join("data");
        create_private_dir(&data_dir).expect("private data directory");
        let handle = ServerLauncher {
            config: bind_config(data_dir, "127.0.0.1:0".to_owned(), "127.0.0.1:0".to_owned()),
            bootstrap: BootstrapMode::Skip,
            node_mode: NodeMode::ReadWrite,
        }
        .launch()
        .await
        .expect("launch real server");
        guard.mark("launched");

        let occupant = BlockingPoolOccupant::park();
        occupant.await_started();
        guard.mark("blocking pool occupied");

        // The stage must be PROVEN reached with the pool parked. Blocking work
        // in flight inhibits the paused clock's auto-advance, so every bounded
        // stage before the join is driven forward by hand, one virtual second at
        // a time, and never by awaiting a timer that cannot fire on its own.
        let (snap_tx, mut snap_rx) = tokio::sync::oneshot::channel::<()>();
        arm_meta_snapshot_join_probe(move || {
            let _ = snap_tx.send(());
        });
        let mut shutdown = tokio::spawn(handle.shutdown());
        let mut reached = false;
        for _ in 0..DRIVE_STEPS {
            tokio::task::yield_now().await;
            if snap_rx.try_recv().is_ok() {
                reached = true;
                break;
            }
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        assert!(
            reached,
            "the meta-snapshot join must be REACHED with the blocking pool parked"
        );
        guard.mark("meta-snapshot join entered while the pool was parked");

        tokio::time::advance(Duration::from_secs(5) + Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
        guard.mark("meta-snapshot's 5 s join budget expired before releasing the pool");
        // The later bounded stages (store release among them) also wait on
        // timers that the parked pool keeps from auto-advancing: drive them too.
        let mut stopped = None;
        for _ in 0..DRIVE_STEPS {
            tokio::select! {
                biased;
                joined = &mut shutdown => {
                    stopped = Some(joined);
                    break;
                }
                () = tokio::task::yield_now() => {}
            }
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        let report = stopped
            .expect("the shutdown must complete once its bounded stages expire")
            .expect("shutdown task");
        assert_eq!(
            report.first_expired_owner_wait().map(|wait| wait.stage),
            Some(ShutdownWaitStage::MetaSnapshotJoin),
            "the driven metadata join must be the first typed expiry: {report:?}"
        );
        // The parked pool makes every earlier bounded stage spend virtual time of
        // the 30 s outer deadline (CI: the join got 4.5 s, the remainder minus the
        // 500 ms reserve), so the budget is nonzero and at most the 5 s cap.
        let budget = report.first_expired_owner_wait().map(|wait| wait.budget);
        assert!(
            budget.is_some_and(|b| !b.is_zero() && b <= Duration::from_secs(5)),
            "metadata join must report its own nonzero budget within the 5 s cap: {report:?}"
        );
        drop(occupant);
        guard.mark("blocking-pool fixture released after the typed timeout");

        assert!(
            report
                .expired_owner_waits()
                .iter()
                .any(|wait| wait.stage == ShutdownWaitStage::MetaSnapshotJoin),
            "the meta-snapshot join expiry must be recorded TYPED: {report:?}"
        );
        assert_eq!(
            report.first_expired_owner_wait().map(|wait| wait.stage),
            Some(ShutdownWaitStage::MetaSnapshotJoin),
            "the FIRST expired wait must be the meta-snapshot join (the stage the test \\
             drove), not a masked outer-deadline entry: {report:?}"
        );
        assert!(
            report
                .first_expired_owner_wait()
                .is_some_and(|wait| !wait.budget.is_zero() && wait.budget <= Duration::from_secs(5)),
            "the recorded budget must be the meta-snapshot join's own, within its 5 s cap: {report:?}"
        );
        assert!(!report.is_clean(), "the report must be unclean: {report:?}");
        assert_eq!(
            report.exit_code(),
            70,
            "the report must exit 70: {report:?}"
        );
    });
}
