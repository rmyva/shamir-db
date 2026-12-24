//! Shutdown proves the end of detached background work: it waits for a
//! derivation whose caller is gone, cancels and then awaits a manual backup,
//! and names a job that outlasts its bound while keeping the data-directory
//! lock. Channels only, no sleeps.

use std::future::Future;
use std::task::{Context, Waker};

use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::argon2_semaphore::Argon2Semaphore;
use shamir_db::ShutdownWaitStage;
use shamir_server_security::background::JobKind;

use super::*;

use crate::boot::config::diagnostics::backup_online::StartBackupError;
use crate::server::server_handle::{
    arm_background_jobs_wait_probe, set_drain_backup_join_bound_for_test,
};
use crate::user_directory::{derive_scram_record_gated, ScramDerivationGate};

async fn launch_plain(data_dir: PathBuf) -> crate::server::ServerHandle {
    ServerLauncher {
        config: bind_config(data_dir, "127.0.0.1:0".to_owned(), "127.0.0.1:0".to_owned()),
        bootstrap: BootstrapMode::Skip,
        node_mode: NodeMode::ReadWrite,
    }
    .launch()
    .await
    .expect("launch real server")
}

/// Resolves once shutdown reaches its wait for the background jobs.
fn jobs_wait_reached() -> tokio::sync::oneshot::Receiver<()> {
    let (reached_tx, reached_rx) = tokio::sync::oneshot::channel::<()>();
    arm_background_jobs_wait_probe(move || {
        let _ = reached_tx.send(());
    });
    reached_rx
}

fn has_jobs_expiry(report: &shamir_db::ShutdownReport) -> bool {
    report
        .expired_owner_waits()
        .iter()
        .any(|wait| wait.stage == ShutdownWaitStage::BackgroundJobsDrain)
}

#[test]
fn shutdown_waits_for_a_derivation_whose_caller_is_gone() {
    run_blocking(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .expect("test runtime")
            .block_on(async {
                timeout(BOUND, run_dropped_derivation())
                    .await
                    .expect("dropped-derivation test bounded");
            })
    });
}

async fn run_dropped_derivation() {
    let temp = tempfile::tempdir().expect("test root");
    let data_dir = temp.path().join("data");
    create_private_dir(&data_dir).expect("private data directory");
    let handle = launch_plain(data_dir).await;
    let jobs = Arc::clone(&handle.background_jobs);

    // The only blocking thread is occupied, so the derivation stays queued.
    let occupant = BlockingPoolOccupant::park();
    occupant.await_started();
    let gate = Arc::new(
        ScramDerivationGate::new(Arc::new(Argon2Semaphore::with_capacity(1)))
            .with_background_jobs(Arc::clone(&jobs)),
    );
    let mut derivation = Box::pin(derive_scram_record_gated(
        "correct horse battery staple".to_owned(),
        KdfParams {
            memory_kb: 19_456,
            time: 2,
            parallelism: 1,
            argon2_version: 0x13,
        },
        gate,
    ));
    let mut context = Context::from_waker(Waker::noop());
    assert!(derivation.as_mut().poll(&mut context).is_pending());
    drop(derivation);
    assert_eq!(jobs.live(), 1, "the dropped derivation's job is counted");

    let reached = jobs_wait_reached();
    let shutdown = tokio::spawn(crate::runtime::drain_server(handle, BOUND));
    timeout(BOUND, reached)
        .await
        .expect("shutdown must reach the job wait")
        .expect("probe channel");
    assert!(
        !shutdown.is_finished(),
        "shutdown must not finish while the derivation job is queued"
    );

    drop(occupant);
    let report = timeout(BOUND, shutdown)
        .await
        .expect("shutdown must finish once the job ran")
        .expect("shutdown task");
    assert_eq!(jobs.live(), 0, "shutdown returned after the job ended");
    assert!(!has_jobs_expiry(&report), "{report:?}");
}

#[test]
fn a_running_manual_backup_is_cancelled_then_awaited() {
    on_big_stack(|| async {
        timeout(BOUND, run_manual_backup())
            .await
            .expect("manual-backup shutdown test bounded");
    });
}

async fn run_manual_backup() {
    let temp = tempfile::tempdir().expect("test root");
    let data_dir = temp.path().join("data");
    let backups = temp.path().join("backups");
    let manual = temp.path().join("manual");
    create_private_dir(&data_dir).expect("private data directory");
    create_private_dir(&backups).expect("private backup directory");
    create_private_dir(&manual).expect("private manual directory");

    let parked = Arc::new(Semaphore::new(0));
    let gate = Arc::new((Mutex::new(WorkerState::default()), Condvar::new()));
    let slot = Arc::new(Mutex::new(None));
    // No scheduled run: the launcher's registry is captured for a manual one.
    let handle = ServerLauncher::new(backup_config(data_dir, backups))
        .with_bootstrap(BootstrapMode::Skip)
        .launch_with_backup_test({
            let parked = Arc::clone(&parked);
            let gate = Arc::clone(&gate);
            let slot = Arc::clone(&slot);
            move |_schedule, registry, _owner, _shutdown| {
                registry.arm_post_run_callback_for_shutdown_test(move |_published: &Path| {
                    parked.add_permits(1);
                    wait_until(&gate, "worker release", |state| state.released);
                    None
                });
                *slot.lock().expect("registry slot") = Some(registry);
                tokio::spawn(async {})
            }
        })
        .await
        .expect("launch real server");
    let registry = slot
        .lock()
        .expect("registry slot")
        .take()
        .expect("the launch recorded the registry");
    registry.start(manual.clone()).expect("start manual backup");
    drop(
        timeout(BOUND, parked.acquire())
            .await
            .expect("the manual run must reach its post-run callback")
            .expect("parked semaphore open"),
    );

    let reached = jobs_wait_reached();
    let shutdown = tokio::spawn(crate::runtime::drain_server(handle, BOUND));
    timeout(BOUND, reached)
        .await
        .expect("shutdown must reach the job wait")
        .expect("probe channel");
    let status = registry.status();
    let finished_early = shutdown.is_finished();
    let second = registry.start(manual);
    release(&gate);

    assert!(status.running, "{status:?}");
    assert!(status.cancel_requested, "{status:?}");
    assert!(!finished_early, "shutdown must wait for the parked run");
    assert!(
        matches!(&second, Err(StartBackupError::Io(error))
            if error.to_string().contains("shutting down")),
        "a start after shutdown began must be refused: {second:?}"
    );
    let report = timeout(BOUND, shutdown)
        .await
        .expect("shutdown must finish once the run was released")
        .expect("shutdown task");
    assert!(!registry.status().running, "the run was joined");
    assert!(report.is_clean(), "{report:?}");
}

/// Restores the drain-side bound even when an assertion fails.
struct ShortDrainBound;

impl ShortDrainBound {
    fn set() -> Self {
        set_drain_backup_join_bound_for_test(Some(Duration::from_secs(1)));
        Self
    }
}

impl Drop for ShortDrainBound {
    fn drop(&mut self) {
        set_drain_backup_join_bound_for_test(None);
    }
}

#[test]
fn a_job_outlasting_the_bounds_is_named_and_keeps_the_lock() {
    on_big_stack(|| async {
        timeout(BOUND, run_outlasting_job())
            .await
            .expect("outlasting-job test bounded");
    });
}

async fn run_outlasting_job() {
    let temp = tempfile::tempdir().expect("test root");
    let data_dir = temp.path().join("data");
    create_private_dir(&data_dir).expect("private data directory");
    let handle = launch_plain(data_dir.clone()).await;
    let jobs = Arc::clone(&handle.background_jobs);
    let held = jobs
        .try_start(JobKind::ScramDerivation)
        .expect("admitted before shutdown");

    let _bound = ShortDrainBound::set();
    let report = timeout(BOUND, crate::runtime::drain_server(handle, TEST_DEADLINE))
        .await
        .expect("shutdown must return with the job still running");

    assert!(has_jobs_expiry(&report), "{report:?}");
    assert!(
        report
            .errors()
            .iter()
            .any(|error| error.contains("password derivation (1)")),
        "the report must name the kind left: {report:?}"
    );
    assert_eq!(report.exit_code(), 70, "{report:?}");
    assert!(
        crate::maintenance_lock::acquire_server(&data_dir).is_err(),
        "an unsettled job must keep the data-directory lock"
    );
    assert!(
        jobs.try_start(JobKind::ScramDerivation).is_none(),
        "no job starts after shutdown began"
    );
    drop(held);
}

/// With no override of the drain bound, a job that never ends costs the
/// shutdown its deadline and a short grace, not two minutes per wait.
#[test]
fn a_hung_job_does_not_keep_the_server_past_its_shutdown_budget() {
    on_big_stack(|| async {
        timeout(BOUND, run_hung_job_within_budget())
            .await
            .expect("hung-job test bounded");
    });
}

async fn run_hung_job_within_budget() {
    let temp = tempfile::tempdir().expect("test root");
    let data_dir = temp.path().join("data");
    create_private_dir(&data_dir).expect("private data directory");
    let handle = launch_plain(data_dir).await;
    let held = Arc::clone(&handle.background_jobs)
        .try_start(JobKind::ScramDerivation)
        .expect("admitted before shutdown");

    let report = timeout(
        Duration::from_secs(60),
        crate::runtime::drain_server(handle, TEST_DEADLINE),
    )
    .await
    .expect("shutdown must not wait out the two-minute fallback bound");

    assert!(has_jobs_expiry(&report), "{report:?}");
    drop(held);
}
