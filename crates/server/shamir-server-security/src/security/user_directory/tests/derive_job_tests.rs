//! A derivation whose caller stopped waiting is still counted until its
//! blocking job ends. Channels only, no sleeps.

use std::future::Future;
use std::sync::mpsc;
use std::sync::Arc;
use std::task::{Context, Waker};
use std::time::Duration;

use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::argon2_semaphore::Argon2Semaphore;
use tokio::time::Instant;

use crate::background::{BackgroundJobs, JobKind};
use crate::user_directory::{derive_scram_record_gated, ScramDerivationError, ScramDerivationGate};

/// Hang detector, not synchronization.
const WATCHDOG: Duration = Duration::from_secs(120);

fn small_kdf() -> KdfParams {
    KdfParams {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

#[test]
fn a_dropped_derivation_stays_counted_until_its_job_ends() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .expect("build single-blocking-worker runtime");

    runtime.block_on(async {
        let jobs = Arc::<BackgroundJobs>::default();
        let gate = Arc::new(
            ScramDerivationGate::new(Arc::new(Argon2Semaphore::with_capacity(1)))
                .with_background_jobs(Arc::clone(&jobs)),
        );

        let (started_tx, started_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel::<()>(1);
        let blocker = tokio::task::spawn_blocking(move || {
            started_tx.send(()).expect("test observes the blocker");
            release_rx
                .recv_timeout(WATCHDOG)
                .expect("test releases the blocker");
        });
        started_rx
            .recv_timeout(WATCHDOG)
            .expect("the only blocking worker is occupied");

        // One poll submits the job, which stays queued behind the blocker.
        let mut derivation = Box::pin(derive_scram_record_gated(
            "correct horse battery staple".to_string(),
            small_kdf(),
            Arc::clone(&gate),
        ));
        let mut context = Context::from_waker(Waker::noop());
        assert!(derivation.as_mut().poll(&mut context).is_pending());
        drop(derivation);

        jobs.close();
        let left = jobs
            .settle(Instant::now() + Duration::from_millis(50))
            .await
            .expect_err("the dropped derivation is still running");
        assert_eq!(left.kinds, vec![(JobKind::ScramDerivation, 1)]);

        release_tx.send(()).expect("blocker still waiting");
        jobs.settle(Instant::now() + WATCHDOG)
            .await
            .expect("the derivation job ends");
        blocker.await.expect("blocker task");

        let refused = derive_scram_record_gated("x".to_string(), small_kdf(), gate).await;
        assert!(matches!(refused, Err(ScramDerivationError::Busy)));
    });
}
