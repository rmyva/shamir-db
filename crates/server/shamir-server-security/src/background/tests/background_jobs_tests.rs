use std::sync::Arc;
use std::time::Duration;

use tokio::time::{timeout, Instant};

use crate::background::{BackgroundJobs, JobKind};

/// Hang detector, not synchronization.
const WATCHDOG: Duration = Duration::from_secs(60);

fn panicking_job() {
    panic!("job panic");
}

#[tokio::test]
async fn a_job_that_outlasts_the_deadline_is_named_by_kind() {
    let jobs = Arc::<BackgroundJobs>::default();
    let held = jobs.try_start(JobKind::OnlineBackup).expect("open");

    let left = jobs
        .settle(Instant::now() + Duration::from_millis(20))
        .await
        .expect_err("the job is still running");
    assert_eq!(left.kinds, vec![(JobKind::OnlineBackup, 1)]);
    assert_eq!(left.to_string(), "online backup (1)");

    drop(held);
    jobs.settle(Instant::now()).await.expect("the job ended");
}

#[tokio::test]
async fn the_last_job_to_end_wakes_the_waiter() {
    let jobs = Arc::<BackgroundJobs>::default();
    let held = jobs.try_start(JobKind::DirectoryWrite).expect("open");
    let (waiting_tx, waiting_rx) = tokio::sync::oneshot::channel();
    let waiter = tokio::spawn({
        let jobs = Arc::clone(&jobs);
        async move {
            let _ = waiting_tx.send(());
            jobs.settle(Instant::now() + WATCHDOG).await
        }
    });

    waiting_rx.await.expect("waiter started");
    drop(held);

    timeout(WATCHDOG, waiter)
        .await
        .expect("woken")
        .expect("waiter task")
        .expect("settled");
}

#[tokio::test]
async fn a_job_that_panics_releases_its_guard() {
    let jobs = Arc::<BackgroundJobs>::default();
    let guard = jobs.try_start(JobKind::ScramDerivation).expect("open");

    let joined = tokio::task::spawn_blocking(guard.cover_blocking(panicking_job)).await;

    assert!(joined.expect_err("the job panics").is_panic());
    assert_eq!(jobs.live(), 0);
    jobs.settle(Instant::now()).await.expect("settled");
}

#[tokio::test]
async fn after_close_new_jobs_are_refused_and_cleanup_is_counted() {
    let jobs = Arc::<BackgroundJobs>::default();
    jobs.close();

    assert!(jobs.try_start(JobKind::OnlineBackup).is_none());
    assert_eq!(jobs.live(), 0);

    let cleanup = jobs.start_cleanup(JobKind::LockRelease);
    let left = jobs
        .settle(Instant::now())
        .await
        .expect_err("cleanup is waited for");
    assert_eq!(left.kinds, vec![(JobKind::LockRelease, 1)]);
    drop(cleanup);
    jobs.settle(Instant::now()).await.expect("settled");
}
