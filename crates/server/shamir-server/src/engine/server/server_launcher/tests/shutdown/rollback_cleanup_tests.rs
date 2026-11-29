//! A failed launch's cleanup must be REPORTED, never silently dropped: every
//! audit/repository failure the shared teardown recorded is logged at error
//! level by [`log_rollback_cleanup`], and the boot error still wins.
//!
//! Mutant killed: the function's body removed, or its `tracing::error!` level
//! lowered to debug — the ring captures debug too, so the level assertion is
//! what fails, not only the "no record at all" case.
//!
//! This first test only checks the FORMATTER (`log_rollback_cleanup` given a
//! hand-built report). The real failed-launch wiring — a launch that fails
//! AFTER the stores opened, the REAL teardown-produced report, the stage
//! name, and the stores actually released — is covered by
//! [`a_real_failed_launch_after_the_stores_open_reports_real_cleanup`] below.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use shamir_connect::server::lockout::{
    InMemoryLockoutStore, LockoutSnapshot, LockoutSnapshotError, LockoutSnapshotSink,
};
use shamir_connect::server::rate_limit::InMemoryRateLimiter;
use shamir_db::ShutdownReport;
use shamir_private_dir::create_private_dir;
use shamir_test_diag::{ring::shared_ring, try_install_global_tracing_ring, FlakeGuard};
use tokio_util::sync::CancellationToken;

use super::rollback_cleanup::{join_meta_snapshot_settled, log_rollback_cleanup};
use crate::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ObservabilityConfig, TlsConfig,
};
use crate::db_handler::NodeMode;
use crate::server::meta_sinks::spawn_meta_snapshot_task;
use crate::server::server_handle::last_rollback_summary;
use crate::server::server_launcher::audit_teardown::inject_teardown_error;
use crate::server::{BootstrapMode, ServerLauncher};

#[test]
fn rollback_meta_snapshot_join_is_clean_when_task_completes() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        // The task runs until its token is cancelled (the rollback cancels the
        // root token first); an uncancelled task would only time out the join.
        let shutdown = CancellationToken::new();
        let task = spawn_meta_snapshot_task(
            Arc::new(InMemoryLockoutStore::new()),
            Arc::new(InMemoryRateLimiter::new(0)),
            shutdown.clone(),
        );
        shutdown.cancel();
        let mut cleanup = ShutdownReport::default();
        assert_eq!(
            join_meta_snapshot_settled("test-meta-clean", Some(task), &mut cleanup).await,
            crate::server::server_handle::Settlement::Settled,
            "clean metadata task must settle"
        );
        assert!(cleanup.is_clean(), "clean metadata join: {cleanup:?}");
    });
}

/// A panicked metadata task is a failed join, not proof of settlement.
/// Mutant: treating every completed JoinHandle as clean.
#[test]
fn rollback_meta_snapshot_join_preserves_join_error() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        let task = spawn_meta_snapshot_task(
            Arc::new(InMemoryLockoutStore::new()),
            Arc::new(InMemoryRateLimiter::new(0)),
            CancellationToken::new(),
        );
        task.handle.abort();
        let mut cleanup = ShutdownReport::default();
        assert_eq!(
            join_meta_snapshot_settled("test-meta-panic", Some(task), &mut cleanup).await,
            crate::server::server_handle::Settlement::Unsettled(
                shamir_db::ShutdownWaitStage::MetaSnapshotJoin
            ),
            "panicked metadata task must be unsettled"
        );
        assert!(
            !cleanup.is_clean(),
            "join error must reach cleanup: {cleanup:?}"
        );
    });
}

/// The timeout case is exercised by `rollback_meta_snapshot_join_is_bounded_with_a_saturated_blocking_pool`.
#[test]
fn launch_rollback_cleanup_logs_errors_and_repository_failures() {
    let _ = try_install_global_tracing_ring();

    // Both failures the report can carry, with inputs unique to this test so
    // no other process-wide log line can satisfy the assertions.
    let mut cleanup = ShutdownReport::default();
    cleanup.add_error("test rollback error alpha");
    cleanup.record(
        "test-repo-beta",
        Err("test repository failure gamma".to_string()),
    );
    log_rollback_cleanup("test-rollback-stage", &cleanup);

    let records = shared_ring().snapshot();
    let stage_field = "stage=\"test-rollback-stage\"";
    let events: Vec<_> = records
        .iter()
        .filter(|record| {
            record.message.contains("launch rollback cleanup error")
                && record.message.contains(stage_field)
        })
        .collect();
    assert!(
        events.iter().any(|record| record.level == "ERROR"
            && record
                .message
                .contains("error=\"test rollback error alpha\"")),
        "every rollback cleanup error must be logged at ERROR for the exact input: {records:?}"
    );
    assert!(
        events.iter().any(|record| record.level == "ERROR"
            && record.message.contains("repository=\"test-repo-beta\"")
            && record
                .message
                .contains("error=\"test repository failure gamma\"")),
        "every rollback repository failure must be logged at ERROR for the exact input: \
         {records:?}"
    );
}

/// A lockout snapshot sink that only reports each save: the final snapshot job
/// calls it, so a save after the occupant was released proves the job had been
/// submitted to the blocking pool and queued behind the occupant.
struct SaveSignal(std::sync::Mutex<std::sync::mpsc::Sender<()>>);

impl LockoutSnapshotSink for SaveSignal {
    fn save(&self, _snapshot: &LockoutSnapshot) -> Result<(), LockoutSnapshotError> {
        let _ = self.0.lock().expect("save signal sender").send(());
        Ok(())
    }

    fn load(&self) -> Result<Option<LockoutSnapshot>, LockoutSnapshotError> {
        Ok(None)
    }
}

/// Releases the blocking-pool fixture even if an assertion unwinds.
struct ReleaseBlockingJob(Option<std::sync::mpsc::Sender<()>>);

impl Drop for ReleaseBlockingJob {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            let _ = release.send(());
        }
    }
}

/// Polls a future exactly once without waiting for it.
async fn poll_once<F: Future + Unpin>(future: &mut F) -> Poll<F::Output> {
    std::future::poll_fn(|cx| Poll::Ready(Pin::new(&mut *future).poll(cx))).await
}

/// The meta-snapshot join of a failed launch is bounded: the task's final
/// snapshot is a blocking-pool job, so with the pool saturated an unbounded
/// `handle.await` never returned the boot error. The pool's only blocking thread
/// is parked before the task is told to stop; the join must stay pending just
/// before its 5 s bound, return once the bound passed, log the expiry for its
/// stage, and return while the pool is still occupied.
///
/// The clock is PAUSED and advanced explicitly (no real-time wait, no race): the
/// snapshot task is the only runnable task, and it is given several scheduler
/// turns to run up to its queued blocking job before the join is first polled.
///
/// Mutants: the bound removed (`task.handle.await`) leaves the join pending
/// after the bound and fails the last poll; a shorter bound completes it before
/// the bound and fails the middle poll; a text that does not name the stage or
/// the cause fails the log assertion.
#[test]
fn rollback_meta_snapshot_join_is_bounded_with_a_saturated_blocking_pool() {
    let _ = try_install_global_tracing_ring();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .max_blocking_threads(1)
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_on_drop = ReleaseBlockingJob(Some(release_tx));
        let occupant_done = Arc::new(AtomicBool::new(false));
        let job_done = Arc::clone(&occupant_done);
        // Detached on purpose: the guard releases it after the timeout assertions.
        drop(tokio::task::spawn_blocking(move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
            job_done.store(true, Ordering::SeqCst);
        }));
        let occupant_deadline = tokio::time::Instant::now() + ROLLBACK_BOUND;
        started_rx
            .recv_timeout(occupant_deadline.saturating_duration_since(tokio::time::Instant::now()))
            .expect("the occupying job must start on the only blocking thread");

        let shutdown = CancellationToken::new();
        let (saved_tx, saved_rx) = std::sync::mpsc::channel();
        let task = spawn_meta_snapshot_task(
            Arc::new(InMemoryLockoutStore::with_snapshot_sink_and_observer(
                Arc::new(SaveSignal(std::sync::Mutex::new(saved_tx))),
                None,
            )),
            Arc::new(InMemoryRateLimiter::new(0)),
            shutdown.clone(),
        );
        shutdown.cancel();
        // The task's first tick is immediate and the cancel wins its select: a few
        // turns take it up to the final snapshot job queued behind the occupant.
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }

        let mut cleanup = ShutdownReport::default();
        let mut join = Box::pin(join_meta_snapshot_settled(
            "test-rollback-meta-join",
            Some(task),
            &mut cleanup,
        ));
        assert!(
            poll_once(&mut join).await.is_pending(),
            "the join must wait for the stuck task"
        );
        tokio::time::advance(Duration::from_millis(4_990)).await;
        assert!(
            poll_once(&mut join).await.is_pending(),
            "the join must still be waiting just before its 5 s bound"
        );
        tokio::time::advance(Duration::from_millis(20)).await;
        assert_eq!(
            poll_once(&mut join).await,
            Poll::Ready(crate::server::server_handle::Settlement::Unsettled(
                shamir_db::ShutdownWaitStage::MetaSnapshotJoin,
            )),
            "the 5 s timeout must settle as a typed metadata-join failure"
        );
        drop(join);
        assert_eq!(
            cleanup.first_expired_owner_wait().map(|wait| wait.stage),
            Some(shamir_db::ShutdownWaitStage::MetaSnapshotJoin),
            "the first typed expiry must be the driven meta-snapshot stage: {cleanup:?}"
        );
        assert_eq!(
            cleanup.first_expired_owner_wait().map(|wait| wait.budget),
            Some(Duration::from_secs(5)),
            "the expired meta-snapshot join must report its 5 s budget: {cleanup:?}"
        );
        assert!(
            !occupant_done.load(Ordering::SeqCst),
            "the single blocking worker is still occupied at the 5 s expiry"
        );
        let records = shared_ring().snapshot();
        assert!(
            records.iter().any(|record| record.level == "ERROR"
                && record.message.contains("launch rollback cleanup error")
                && record.message.contains("stage=\"test-rollback-meta-join\"")
                && record
                    .message
                    .contains("error=\"meta snapshot task did not stop within 5s")),
            "the expired join must be logged at ERROR: {records:?}"
        );

        drop(release_on_drop);
        saved_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the queued final snapshot must run after releasing the worker");
    });
}

/// Generous bound for a real (failed or relaunched) boot and its shutdown.
const ROLLBACK_BOUND: std::time::Duration = std::time::Duration::from_secs(180);

/// A server config whose data listener binds `127.0.0.1:<port>`; port 0 lets
/// the OS pick. No fixed observability port, so parallel tests never collide.
fn rollback_boot_config(data_dir: PathBuf, port: u16) -> Config {
    Config {
        data_dir: data_dir.clone(),
        logging: LoggingConfig {
            level: "warn".into(),
            slow_query_threshold_ms: 0,
            file: None,
            flush_interval_ms: 2000,
        },
        durability: Default::default(),
        transactions: Default::default(),
        tokens: Default::default(),
        kdf_defaults: KdfConfig {
            memory_kb: 19_456,
            time: 2,
            parallelism: 1,
            argon2_version: 0x13,
        },
        argon2_concurrent_max: 64,
        listeners: vec![ListenerConfig {
            kind: ListenerKind::Http,
            addr: format!("127.0.0.1:{port}"),
            profile: None,
            http: crate::boot::config::HttpListenerSettings {
                tls: Some(false),
                ..Default::default()
            },
            path: None,
            kdf_override: None,
            browser_origin_allowlist: Vec::new(),
        }],
        tls: TlsConfig {
            cert_path: data_dir.join("cert.pem"),
            key_path: data_dir.join("key.pem"),
        },
        security: crate::config::SecurityConfig::default(),
        audit: Default::default(),
        observability: ObservabilityConfig {
            addr: "127.0.0.1:0".into(),
            allow_public_metrics: false,
        },
        replication: None,
        backup: None,
    }
}

/// A REAL failed launch whose failure fires AFTER the stores were opened: the
/// HTTP listener cannot bind because the test already holds its port, so
/// `launch()` rolls back through the shared audit teardown and
/// `log_rollback_cleanup("listener bind", ..)` with the REAL cleanup report
/// object. A teardown failure after the stores opened is not deterministically
/// reproducible through the bind failure alone, so the real report is given
/// one typed error through the cfg(test) seam INSIDE `teardown_audit` itself,
/// added to the teardown's own report before it returns — so a rollback arm
/// that discards teardown's entries or logs a different report object fails
/// the log assertion. The teardown's own failure-to-entry mapping is pinned by
/// the audit-teardown tests; this test pins the report-object identity, the
/// logging path, the stage name, the boot error and the lock-retaining retry.
///
/// This injected-error case covers preservation of the original BootError and
/// the lock-retaining retry. It does not establish that a meta snapshot owns
/// the lock: the injected teardown error is a possible holder/reason only.
///
/// Mutants killed: the rollback logging a FABRICATED report instead of the
/// real one; the cleanup log dropped entirely; the boot error swallowed; and
/// the rollback leaking the stores (the relaunch then cannot take the
/// data_dir's fjall locks and fails).
#[test]
fn a_clean_failed_launch_after_the_stores_open_releases_lock_for_retry() {
    let blocker = std::net::TcpListener::bind("127.0.0.1:0").expect("bind the port blocker");
    let port = blocker.local_addr().expect("blocker address").port();
    let temp = tempfile::tempdir().expect("test root");
    let data_dir = temp.path().join("data");
    create_private_dir(&data_dir).expect("private data directory");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let deadline = std::time::Instant::now() + ROLLBACK_BOUND;

    let launch = runtime
        .block_on(async {
            tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                ServerLauncher {
                    config: rollback_boot_config(data_dir.clone(), port),
                    bootstrap: BootstrapMode::Skip,
                    node_mode: NodeMode::ReadWrite,
                }
                .launch(),
            )
            .await
        })
        .expect("failed launch bounded");
    let error = match launch {
        Ok(_) => panic!("the held port must fail the launch after the stores opened"),
        Err(error) => error,
    };
    let original_message = error.to_string();
    assert!(
        original_message.contains("listener bind")
            && original_message.contains("HTTP bind")
            && original_message.contains(&port.to_string()),
        "the original listener-bind boot error must be preserved: {original_message}"
    );

    drop(blocker);
    runtime
        .block_on(async {
            tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                ServerLauncher {
                    config: rollback_boot_config(data_dir.clone(), 0),
                    bootstrap: BootstrapMode::Skip,
                    node_mode: NodeMode::ReadWrite,
                }
                .launch(),
            )
            .await
        })
        .expect("same-process relaunch bounded")
        .unwrap_or_else(|error| {
            panic!(
                "clean rollback releases lock and stores: {error:?}; rollback summary: {}",
                last_rollback_summary()
            )
        });
}

/// A failed launch whose own rollback stages settle cleanly still cannot release
/// the instance lock when the final barrier finds a held store root.
/// Two independent mutants are killed. Moving the barrier inside the failing
/// launch frame is killed by requiring the barrier's held-root vector to contain
/// ONLY `stale_store`: the outer barrier runs after boot-owned store references
/// have dropped. Unconditionally calling `release_clean` despite the unsettled
/// barrier is killed by unlocking this fixture before same-directory retry,
/// which must still return `AlreadyRunning`.
#[test]
fn failed_launch_keeps_instance_lock_when_final_store_barrier_is_not_released() {
    let guard = FlakeGuard::with_watchdog(
        "failed_launch_keeps_instance_lock_when_final_store_barrier_is_not_released",
        Duration::from_secs(300),
    );
    let blocker = std::net::TcpListener::bind("127.0.0.1:0").expect("bind port blocker");
    let port = blocker.local_addr().expect("blocker address").port();
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let expected_bind_error = runtime
        .block_on(tokio::net::TcpListener::bind(addr))
        .expect_err("the retained blocker owns this address");
    let expected_error =
        crate::server::BootError::Bind(format!("HTTP bind {addr}: {expected_bind_error}"));
    let expected_error_text = expected_error.to_string();
    let temp = tempfile::tempdir().expect("test root");
    let data_dir = temp.path().join("data");
    create_private_dir(&data_dir).expect("private data directory");

    // Boot ignores an unrelated fjall-shaped root, but the final release
    // barrier discovers it and sees the lock held by this test.
    let stale = data_dir.join("stale_store");
    std::fs::create_dir_all(&stale).expect("stale store dir");
    std::fs::write(stale.join("version"), b"v").expect("version marker");
    std::fs::write(stale.join("lock"), b"").expect("lock file");
    let held_store_lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(stale.join("lock"))
        .expect("open stale store lock");
    held_store_lock
        .try_lock()
        .expect("test holds stale store lock");
    let _unlock_on_drop = UnlockStoreLock(held_store_lock);
    guard.mark("stale fjall-shaped store lock held");

    let deadline = std::time::Instant::now() + ROLLBACK_BOUND;
    let launch = runtime
        .block_on(async {
            tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                ServerLauncher {
                    config: rollback_boot_config(data_dir.clone(), port),
                    bootstrap: BootstrapMode::Skip,
                    node_mode: NodeMode::ReadWrite,
                }
                .launch(),
            )
            .await
        })
        .expect("failed launch bounded");
    drop(blocker);
    let error = match launch {
        Ok(_) => panic!("held listener port must cause a failed launch"),
        Err(error) => error,
    };
    let error_text = error.to_string();
    assert!(
        matches!(&error, crate::server::BootError::Bind(_)),
        "the original BootError variant must remain Bind: {error:?}"
    );
    assert_eq!(
        error_text, expected_error_text,
        "the original listener-bind failure's text must be returned unchanged"
    );
    guard.mark("original listener-bind BootError returned after rollback");

    let summary = last_rollback_summary();
    assert!(
        summary.contains("stage=listener bind")
            && summary.contains("settlement_before_store_barrier=Settled")
            && summary.contains(&format!("store_release=StillLocked([{:?}])", stale))
            && summary.contains("final_settlement=Unsettled(StoreReleaseProbe)")
            && summary.contains("cleanup=ShutdownReport")
            && summary.contains("StoreReleaseProbe")
            && summary.contains("stores still held after the release timeout")
            && summary.contains("stale_store"),
        "rollback summary must show settled stages followed by the held-store barrier: {summary}"
    );
    guard.mark("rollback summary records Settled stages and StillLocked barrier");

    // Release the fixture lock before retry: the retry's AlreadyRunning result
    // must come from the retained data-directory lock, not the stale store.
    _unlock_on_drop.unlock().expect("release stale store lock");
    let retry = runtime.block_on(async {
        tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            ServerLauncher {
                config: rollback_boot_config(data_dir.clone(), 0),
                bootstrap: BootstrapMode::Skip,
                node_mode: NodeMode::ReadWrite,
            }
            .launch(),
        )
        .await
    });
    let retry_error = match retry {
        Ok(Err(error)) => error,
        Ok(Ok(_)) => panic!("non-Released final barrier must retain the instance lock"),
        Err(_) => panic!("same-directory retry must not hang"),
    };
    assert!(
        matches!(&retry_error, crate::server::BootError::AlreadyRunning(path) if path == &data_dir),
        "retry must be AlreadyRunning for the same data directory: {retry_error:?}"
    );
    guard.mark("same-directory retry returned AlreadyRunning");
}

/// Unlocks the fixture's file even if the test unwinds before its explicit release.
struct UnlockStoreLock(std::fs::File);

impl UnlockStoreLock {
    fn unlock(&self) -> std::io::Result<()> {
        self.0.unlock()
    }
}

impl Drop for UnlockStoreLock {
    fn drop(&mut self) {
        let _ = self.unlock();
    }
}

#[test]
fn a_real_failed_launch_after_the_stores_open_reports_real_cleanup_and_retry_is_already_running() {
    let _ = try_install_global_tracing_ring();
    let blocker = std::net::TcpListener::bind("127.0.0.1:0").expect("bind the port blocker");
    let port = blocker.local_addr().expect("blocker address").port();
    let _injection = inject_teardown_error(
        "injected rollback teardown failure after the stores opened".to_string(),
    );

    let temp = tempfile::tempdir().expect("test root");
    let data_dir = temp.path().join("data");
    create_private_dir(&data_dir).expect("private data directory");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");

    let deadline = std::time::Instant::now() + ROLLBACK_BOUND;

    let boot_data_dir = data_dir.clone();
    let launch = runtime.block_on(async {
        tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            Box::pin(
                ServerLauncher {
                    config: rollback_boot_config(boot_data_dir, port),
                    bootstrap: BootstrapMode::Skip,
                    node_mode: NodeMode::ReadWrite,
                }
                .launch(),
            ),
        )
        .await
    });
    let launch = launch.expect("failed launch bounded");
    let error = match launch {
        Ok(_handle) => panic!("the held port must fail the launch after the stores opened"),
        Err(error) => error,
    };
    let original_message = error.to_string();
    assert!(
        original_message.contains("listener bind")
            && original_message.contains("HTTP bind")
            && original_message.contains(&port.to_string()),
        "the original listener-bind boot error must be preserved: {original_message}"
    );

    let records = shared_ring().snapshot();
    assert!(
        records.iter().any(|record| record.level == "ERROR"
            && record.message.contains("launch rollback cleanup error")
            && record.message.contains("stage=\"listener bind\"")
            && record
                .message
                .contains("error=\"injected rollback teardown failure after the stores opened\"")),
        "the REAL cleanup report's error must be logged at ERROR for stage \
         \"listener bind\": {records:?}"
    );

    // Injected cleanup failure keeps the lock despite releasing the fjall stores.
    // A same-process relaunch must fail specifically on the data-directory lock.
    let retry_error = match runtime
        .block_on(async {
            tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                ServerLauncher {
                    config: rollback_boot_config(data_dir.clone(), 0),
                    bootstrap: BootstrapMode::Skip,
                    node_mode: NodeMode::ReadWrite,
                }
                .launch(),
            )
            .await
        })
        .expect("rollback retry bounded")
    {
        Ok(_) => panic!("unclean rollback must retain its instance lock"),
        Err(error) => error,
    };
    assert!(
        matches!(&retry_error, crate::server::BootError::AlreadyRunning(path) if path == &data_dir),
        "the failed retry must be AlreadyRunning for this data directory: {retry_error}"
    );
}
