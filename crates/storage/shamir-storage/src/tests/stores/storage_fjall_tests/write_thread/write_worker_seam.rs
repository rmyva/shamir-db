//! Test/verification seam for the Fjall write worker's `submit` admission
//! path. Child module of `storage_fjall` (declared there with `#[path]`);
//! `submit`/`WriteJob` are `pub(super)` in the worker module and imported
//! explicitly here.

use super::worker::{join_off_the_runtime, submit, WriteJob};
use crate::error::DbResult;
use bytes::Bytes;
use tokio::sync::{mpsc, oneshot};

fn tjob(reply: oneshot::Sender<DbResult<()>>) -> WriteJob {
    WriteJob::Transact {
        ops: Vec::new(),
        reply,
    }
}

pub async fn submit_closed() -> DbResult<()> {
    let (tx, rx) = mpsc::channel(1);
    drop(rx);
    submit(&tx, || {}, tjob).await
}

pub async fn submit_dropped_reply() -> DbResult<()> {
    let (tx, mut rx) = mpsc::channel(1);
    let worker = std::thread::spawn(move || {
        if let Some(WriteJob::Transact { reply, .. }) = rx.blocking_recv() {
            drop(reply);
        }
    });
    let result = submit(&tx, || {}, tjob).await;
    drop(tx);
    let _ = worker.join();
    result
}

/// Test-only, uncontended saturation signal (RV-STORAGE-9E9A0A71 round 2):
/// fired by `submit`'s `TrySendError::Full` arm, so a test can PROVE the
/// submitter actually observed a full queue before releasing the worker.
static SUBMIT_FULL_SIGNAL: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>> =
    std::sync::Mutex::new(None);

/// Arm the signal; returns the receiver the test awaits.
pub(crate) fn arm_submit_full_signal() -> oneshot::Receiver<()> {
    let (tx, rx) = oneshot::channel();
    *SUBMIT_FULL_SIGNAL.lock().unwrap() = Some(tx);
    rx
}

/// Fire the saturation signal, if armed (test-only).
pub(crate) fn notify_submit_full_for_tests() {
    if let Some(tx) = SUBMIT_FULL_SIGNAL.lock().unwrap().take() {
        let _ = tx.send(());
    }
}

// Test-only publication signal (#2712), scoped to the ARMING thread: fired
// by `submit` after `permit.send` — the job is in the queue, so any worker
// that looks next will find it — letting a test release a paused ending
// thread exactly then, instead of inferring publication from `capacity()`
// (which already drops at `try_reserve`, before the job exists). Being
// thread-local, a submitter running on another thread (e.g. a parallel
// test) can never fire a foreign signal.
thread_local! {
    static JOB_PUBLISHED: std::cell::RefCell<Option<tokio::sync::oneshot::Sender<()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Armed the publication signal on the current thread; disarms on drop, so
/// a submitter that exits before publishing disconnects the receiver.
pub struct JobPublishedGuard;

impl Drop for JobPublishedGuard {
    fn drop(&mut self) {
        JOB_PUBLISHED.with(std::cell::RefCell::take);
    }
}

/// Arm the publication signal for the CURRENT thread; the receiver is
/// notified after `submit` on this thread publishes a job.
pub(crate) fn arm_job_published_signal() -> (JobPublishedGuard, oneshot::Receiver<()>) {
    let (tx, rx) = oneshot::channel();
    JOB_PUBLISHED.with(|slot| *slot.borrow_mut() = Some(tx));
    (JobPublishedGuard, rx)
}

/// Fire the publication signal on the current thread, if armed (test-only).
pub(crate) fn notify_job_published_for_tests() {
    JOB_PUBLISHED.with(|slot| {
        if let Some(tx) = slot.borrow_mut().take() {
            let _ = tx.send(());
        }
    });
}

/// RV-STORAGE-9E9A0A71 oracle: admitting against a FULL bounded queue must
/// not block the polling executor thread. The worker drains only once
/// `release_rx` fires — producible only by another task polled on the SAME
/// runtime while `submit` is pending — so blocking admission deadlocks it.
pub async fn submit_full_queue_pends_until_released(
    release_rx: oneshot::Receiver<()>,
) -> DbResult<()> {
    let (tx, mut rx) = mpsc::channel::<WriteJob>(1);
    tx.try_send(tjob(oneshot::channel().0)).ok();
    let worker = std::thread::spawn(move || {
        if release_rx.blocking_recv().is_err() {
            return;
        }
        while let Some(job) = rx.blocking_recv() {
            if let WriteJob::Transact { reply, .. } = job {
                let _ = reply.send(Ok(()));
            }
        }
    });
    let result = submit(&tx, || {}, tjob).await;
    drop(tx);
    let _ = worker.join();
    result
}

/// Queue of one slot, three submitters polled in the order a, b, c, where c
/// arrives after a slot has just been freed: the order the jobs reach the
/// consumer in.
pub async fn admission_order_of_a_full_queue() -> Vec<usize> {
    let (tx, mut rx) = mpsc::channel::<WriteJob>(1);
    tx.try_send(tjob(oneshot::channel().0)).ok();
    let tagged = |tag: usize| {
        move |reply| WriteJob::Insert {
            value: Bytes::from(vec![tag as u8]),
            reply,
        }
    };
    let mut a = Box::pin(submit::<crate::types::RecordKey>(&tx, || {}, tagged(1)));
    let mut b = Box::pin(submit::<crate::types::RecordKey>(&tx, || {}, tagged(2)));
    let mut c = Box::pin(submit::<crate::types::RecordKey>(&tx, || {}, tagged(3)));
    assert!(futures::poll!(&mut a).is_pending());
    assert!(futures::poll!(&mut b).is_pending());
    // Frees the only slot; `c` must not take it ahead of `a` and `b`.
    assert!(rx.recv().await.is_some());
    assert!(futures::poll!(&mut c).is_pending());

    let mut order = Vec::new();
    // Kept alive: a dropped reply would finish a submitter we still poll.
    let mut replies = Vec::new();
    for _ in 0..3 {
        // Newest first, so only the queue order decides.
        let _ = futures::poll!(&mut c);
        let _ = futures::poll!(&mut b);
        let _ = futures::poll!(&mut a);
        match rx.try_recv() {
            Ok(WriteJob::Insert { value, reply, .. }) => {
                order.push(usize::from(value[0]));
                replies.push(reply);
            }
            _ => break,
        }
    }
    order
}

/// Joining a busy worker thread on the only runtime worker: the joined thread
/// ends only after another task of that runtime has run.
pub async fn join_leaves_the_runtime_running() {
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let busy = std::thread::spawn(move || {
        let _ = release_rx.blocking_recv();
    });
    let joiner = tokio::spawn(async move {
        // Spawned from this worker, so it waits in this worker's queue.
        let other = tokio::spawn(async move {
            let _ = release_tx.send(());
        });
        join_off_the_runtime(busy);
        let _ = other.await;
    });
    let _ = joiner.await;
}
